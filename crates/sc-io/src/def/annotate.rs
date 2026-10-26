//! Annotate mode: DEF placement and floorplan on a design that has a netlist.
//!
//! The file must agree with the netlist: the same top module name, the same instances with
//! the same masters and, when the file has `NETS`, the same connections. The netlist changes
//! only by the physical-only components, which the file may add. Every check runs before the
//! first database call.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, LibCellId, ModuleId, NameId, NetId, PortId};
use sc_db::library::{MasterClass, PinUse};
use sc_db::{Design, MasterRef, PlaceStatus};

use crate::Span;
use crate::codes::{
    DEF0102, DEF0103, DEF0104, DEF0115, DEF0116, DEF0117, DEF0118, DEF0122, DEF0123,
};
use crate::def::load::{Bail, DefSummary, Loader, Mode, NetKey, Plan, Step, count, key};
use crate::def::model::{NameBit, NetConn, NetUse, Placement};

/// What the checks found out about the netlist and the file.
pub(super) struct Annotation {
    top: ModuleId,
    /// The live instances of the top module by name.
    insts: HashMap<String, (InstId, LibCellId)>,
    /// Per component, its netlist instance, or `None` for a physical-only component to add.
    pub(super) comp_inst: Vec<Option<InstId>>,
    /// The live ports of the top module in port order.
    pub(super) ports: Vec<(PortId, NetKey)>,
    /// The `PINS` entries that are ports, by name; supply and special entries are left out.
    pub(super) pin_ix: HashMap<NetKey, usize>,
    /// The `PINS` entries that are skipped.
    skipped_pins: HashSet<NetKey>,
    /// The instances that stay unplaced after the load, with the span to report.
    pub(super) unplaced: Vec<(String, Span)>,
}

fn name(d: &Design, id: NameId) -> &str {
    d.names.get(id.raw())
}

fn is_supply(use_: Option<&NetUse>) -> bool {
    matches!(use_, Some(NetUse::Power | NetUse::Ground))
}

fn show(n: &NameBit) -> String {
    match n.bit {
        Some(b) => format!("{}[{b}]", n.name),
        None => n.name.clone(),
    }
}

impl Loader<'_> {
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
            let n = name(nl, *nl.insts.name.get(i)).to_owned();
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
        let ports = (0..nl.ports.len())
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
        Ok(Annotation {
            top,
            insts,
            comp_inst: Vec::new(),
            ports,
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
    pub(super) fn annotate_components(
        &mut self,
        nl: &Design,
        ann: &mut Annotation,
        comp_ix: &HashMap<&str, usize>,
    ) -> Step<()> {
        let def = self.def;
        let mut bad = false;
        let mut inst_comp: HashMap<InstId, usize> = HashMap::new();
        let mut added = Vec::new();
        for (i, c) in def.components.iter().enumerate() {
            ann.comp_inst.push(None);
            let first = comp_ix.get(c.name.value.as_str()) == Some(&i);
            let Some(cell) = self.libs.cell(&c.master.value).filter(|_| first) else {
                continue;
            };
            match ann.insts.get(c.name.value.as_str()) {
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
        // The instances that stay unplaced, in instance order, then the added components.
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
                        "a netlist instance is not in COMPONENTS and stays unplaced",
                    );
                    if status == PlaceStatus::Unplaced {
                        ann.unplaced.push((n.clone(), def.design.span));
                    }
                }
                Some(&ci) => {
                    let c = &def.components[ci];
                    if matches!(c.place, Placement::Unplaced) && status == PlaceStatus::Unplaced {
                        ann.unplaced.push((n.clone(), c.name.span));
                    }
                }
            }
        }
        for i in added {
            let c = &def.components[i];
            if matches!(c.place, Placement::Unplaced) {
                ann.unplaced.push((c.name.value.clone(), c.name.span));
            }
        }
        if bad { Err(Bail) } else { Ok(()) }
    }

    /// Checks that the `PINS` entries are ports of the top module.
    pub(super) fn annotate_pins(&mut self, ann: &mut Annotation) -> Step<()> {
        let def = self.def;
        let ports: HashSet<&NetKey> = ann.ports.iter().map(|(_, k)| k).collect();
        let mut bad = false;
        for (i, p) in def.pins.iter().enumerate() {
            let k = key(&p.name.value);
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
            } else if ports.contains(&k) {
                ann.pin_ix.insert(k, i);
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
        }
        if bad { Err(Bail) } else { Ok(()) }
    }

    /// Compares the nets of the file with the nets of the netlist.
    pub(super) fn annotate_nets(&mut self, nl: &Design, ann: &Annotation) -> Step<()> {
        let def = self.def;
        let Some(nets) = &def.nets else {
            return Ok(());
        };
        // The netlist side: the connections of every live net of the top module.
        let pins = nl.net_pins();
        let mut have: BTreeMap<NetKey, BTreeSet<String>> = BTreeMap::new();
        for i in 0..nl.nets.len() {
            let id = NetId::new(i);
            if !*nl.nets.alive.get(i) || *nl.nets.parent.get(i) != ann.top {
                continue;
            }
            let set = have
                .entry((
                    name(nl, *nl.nets.name.get(i)).to_owned(),
                    nl.nets.bit_of(id),
                ))
                .or_default();
            for &p in pins.row(i as usize) {
                let inst = *nl.pins.inst.get(p.raw());
                set.insert(format!(
                    "{} {}",
                    name(nl, *nl.insts.name.get(inst.raw())),
                    name(nl, *nl.pins.port.get(p.raw()))
                ));
            }
            for (port, (n, bit)) in &ann.ports {
                if nl.ports.net_of(*port) == Some(id) {
                    set.insert(format!(
                        "PIN {}",
                        show(&NameBit {
                            name: n.clone(),
                            bit: *bit
                        })
                    ));
                }
            }
        }
        let mut bad = false;
        let mut seen: HashSet<NetKey> = HashSet::new();
        for n in nets {
            let k = key(&n.name.value);
            if n.special {
                self.note(
                    DEF0123,
                    "NETS",
                    "SPECIAL",
                    n.name.span,
                    "a special net is skipped, the netlist has no such net",
                );
                seen.insert(k);
                continue;
            }
            let mut want = BTreeSet::new();
            for c in &n.conns {
                match c {
                    NetConn::Comp { comp, pin } => {
                        want.insert(format!("{} {}", comp.value, pin.value));
                    }
                    NetConn::Pin(p) if ann.skipped_pins.contains(&key(&p.value)) => {}
                    NetConn::Pin(p) => {
                        want.insert(format!("PIN {}", show(&p.value)));
                    }
                }
            }
            let empty = BTreeSet::new();
            let got = have.get(&k).unwrap_or(&empty);
            bad |= self.net_diff(
                &n.name.value,
                n.name.span,
                &want,
                got,
                have.contains_key(&k),
            );
            seen.insert(k);
        }
        for (k, got) in &have {
            if !seen.contains(k) {
                let nb = NameBit {
                    name: k.0.clone(),
                    bit: k.1,
                };
                bad |= self.net_diff(&nb, def.design.span, &BTreeSet::new(), got, true);
            }
        }
        if bad { Err(Bail) } else { Ok(()) }
    }

    /// Reports a net whose connections differ. True when it differs.
    fn net_diff(
        &mut self,
        net: &NameBit,
        span: Span,
        want: &BTreeSet<String>,
        got: &BTreeSet<String>,
        in_netlist: bool,
    ) -> bool {
        if in_netlist && want == got {
            return false;
        }
        let only_def: Vec<&String> = want.difference(got).collect();
        let only_nl: Vec<&String> = got.difference(want).collect();
        let n = show(net);
        let msg = if in_netlist {
            format!(
                "net `{n}` differs from the netlist: {} connections only in the file, {} only in the netlist",
                only_def.len(),
                only_nl.len()
            )
        } else {
            format!("net `{n}` is not in the netlist")
        };
        self.diags.push(
            Diagnostic::error(DEF0104, msg)
                .at(span.loc(self.file))
                .with_payload(serde_json::json!({
                    "net": n,
                    "only_in_def": only_def,
                    "only_in_netlist": only_nl,
                })),
        );
        true
    }

    /// The database calls of annotate mode.
    pub(super) fn annotate(&mut self, plan: &Plan, txn: &mut sc_db::Txn<'_>) -> Step<DefSummary> {
        let def = self.def;
        let libs = self.libs.clone();
        let ann = plan.ann.as_ref().ok_or(Bail)?;
        self.floorplan(txn)?;
        let mut insts = Vec::with_capacity(def.components.len());
        for (i, c) in def.components.iter().enumerate() {
            let inst = if let Some(inst) = ann.comp_inst[i] {
                inst
            } else {
                let (cell, _) = plan.comps[i];
                let r = txn.add_inst(&c.name.value, ann.top, MasterRef::LibCell(cell));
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
    use sc_api::diag::{Code, Diagnostic, Severity};
    use sc_core::geom::Orient;
    use sc_core::id::{InstId, NetId, PortId};
    use sc_db::{Db, MasterRef, PlaceStatus, PortDir};

    use crate::codes::{
        DEF0102, DEF0103, DEF0104, DEF0112, DEF0115, DEF0116, DEF0117, DEF0118, DEF0122, DEF0123,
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
            .map(|x| txn.add_net(x, top).unwrap())
            .collect();
        let pa = txn.add_port(top, "a", None, PortDir::Input).unwrap();
        txn.connect_port(pa, Some(nets[0])).unwrap();
        let py = txn.add_port(top, "y", None, PortDir::Output).unwrap();
        txn.connect_port(py, Some(nets[1])).unwrap();
        let mut cell = |name: &str, master: &str, which: [usize; 2]| {
            let lib_cell = libs.cell(master).unwrap();
            let inst = txn
                .add_inst(name, top, MasterRef::LibCell(lib_cell))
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
        let (s, d) = load(&parse(src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = txn.commit("def");
        (db, s, d)
    }

    fn annotate_with(db: &mut Db, src: &str, o: LoadOptions) -> Loaded {
        let before = db.snapshot().design;
        let mut txn = db.begin();
        let r = load(&parse(src), o, &mut txn);
        if r.is_err() {
            assert!(txn.design().content_eq(&before), "design changed: {r:#?}");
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
        d.iter().filter(|x| x.code == *code).collect()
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
        assert!(diags.iter().all(|d| d.severity != Severity::Error));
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
    fn annotate_component_errors() {
        let rest = "COMPONENTS 3 ;\n - u1 INV ;\n - u2 INV ;\n - u9 BUF ;\nEND COMPONENTS\n";
        let e = annotate_err(&body(rest));
        assert_eq!(codes(&e), ["DEF0103", "DEF0102"]);
        assert!(e[0].message.contains("`u1`") && e[0].message.contains("BUF"));
        assert_eq!(has(&e, &DEF0102), 1);
        assert_eq!(has(&e, &DEF0103), 1);
    }

    #[test]
    fn annotate_net_mismatch() {
        let rest = &format!(
            "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\n{PINS}NETS 2 ;\n - n1 ( PIN a ) ( u2 A ) ;\n - n9 ( u1 Y ) ;\nEND NETS\n"
        );
        let e = annotate_err(&body(rest));
        // n1 differs, n9 is not in the netlist, n2 and n3 are not in the file.
        assert_eq!(codes(&e), ["DEF0104"; 4]);
        let n1 = e.iter().find(|d| d.payload["net"] == "n1").unwrap();
        assert_eq!(n1.payload["only_in_def"], serde_json::json!(["u2 A"]));
        assert_eq!(n1.payload["only_in_netlist"], serde_json::json!(["u1 A"]));
        let n9 = e.iter().find(|d| d.payload["net"] == "n9").unwrap();
        assert_eq!(n9.payload["only_in_def"], serde_json::json!(["u1 Y"]));
        assert_eq!(n9.payload["only_in_netlist"], serde_json::json!([]));
        let n2 = e.iter().find(|d| d.payload["net"] == "n2").unwrap();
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
    fn annotate_missing_component_note() {
        let rest = "COMPONENTS 1 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n";
        let (db, s, diags) = annotate_ok(&body(rest));
        assert_eq!((s.components, s.unplaced), (1, 1));
        let n = notes(&diags, &DEF0117);
        assert_eq!((n.len(), n[0].severity), (1, Severity::Note));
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
        txn.add_inst("h1", top, MasterRef::Module(sub)).unwrap();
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

    #[test]
    fn annotate_skips_special_and_supply_pins() {
        let top = "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 INV ;\nEND COMPONENTS\nPINS 4 ;\n - VDD + NET VDD + SPECIAL + USE POWER ;\n - VSS + NET VSS + USE GROUND + DIRECTION INOUT ;\n - sp + NET sp + SPECIAL + DIRECTION INPUT ;\n - a + NET n1 + DIRECTION INPUT ;\nEND PINS\n";
        let nets = |n3: &str| {
            format!(
                "NETS 4 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ;\n - VDD ( PIN VDD ) ;\n{n3}END NETS\nSPECIALNETS 2 ;\n - n2 ;\n - VDD ;\nEND SPECIALNETS\n"
            )
        };
        // n2 and VDD are special; n3 is missing from NETS.
        let e = annotate_err(&body(&format!("{top}{}", nets(""))));
        assert_eq!(codes(&e), ["DEF0104"]);
        assert_eq!(e[0].payload["net"], "n3");
        let (_, _, diags) = annotate_ok(&body(&format!("{top}{}", nets(" - n3 ( u2 Y ) ;\n"))));
        assert_eq!(has(&diags, &DEF0118), 0);
        let n = notes(&diags, &DEF0123);
        assert!(n.iter().all(|x| x.severity == Severity::Note));
        let total: u64 = n.iter().map(|x| x.payload["count"].as_u64().unwrap()).sum();
        // VDD, VSS and sp from PINS, and the special nets n2 and VDD.
        assert_eq!(total, 5);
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
        };
        let mut db = netlist_db();
        // u2 is missing from COMPONENTS: the annotate half of DEF0111.
        let rest = "COMPONENTS 1 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n";
        let e = annotate_with(&mut db, &body(rest), placed.clone())
            .err()
            .unwrap();
        assert_eq!(codes(&e), ["DEF0111"]);
        assert!(e[0].message.contains("1 instances") && e[0].message.contains("`u2`"));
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
        // with `content_eq`. This one fails late in the file, after valid components.
        let rest = "COMPONENTS 2 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV + PLACED ( 9 0 ) N ;\nEND COMPONENTS\nBLOCKAGES 1 ;\n - LAYER M9 RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n";
        assert_eq!(codes(&annotate_err(&body(rest))), ["DEF0109"]);
    }
}
