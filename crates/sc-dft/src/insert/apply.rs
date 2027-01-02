//! The serial edits of the insertion: signals down the hierarchy, the links of the chains, the
//! gates and the reset fixes.
//!
//! This part is serial and edit-sized: one edit per link of a chain (a connection, plus one
//! port, pin and net for each module boundary the link crosses), one per clock gate and one per
//! reset fix. Nothing here loops over the design; the plans it applies were made in parallel.

use std::collections::HashMap;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId, NetId, PinId};
use craft_db::{Design, MasterRef, PortDir, Txn};

use super::cells::Kit;
use super::scan::Namer;
use super::segment::{CellPlan, Sense, Slot};
use crate::codes::{INTERNAL, NO_CELL};

/// A signal a cell takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Sig {
    ScanEnable,
    ScanEnableN,
    TestMode,
    TestModeN,
}

impl Sig {
    fn base(self) -> Sig {
        match self {
            Sig::ScanEnableN => Sig::ScanEnable,
            Sig::TestModeN => Sig::TestMode,
            s => s,
        }
    }

    fn inverted(self) -> bool {
        matches!(self, Sig::ScanEnableN | Sig::TestModeN)
    }
}

/// A module of the hierarchy: its ID and the instance (in its parent row) that holds it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModRef {
    pub id: ModuleId,
    pub parent: Option<(usize, InstId)>,
}

pub(crate) struct Applier<'t, 'a> {
    pub txn: &'t mut Txn<'a>,
    pub kit: Kit,
    pub namer: Namer,
    pub mods: Vec<ModRef>,
    memo: HashMap<(usize, Sig), NetId>,
    /// The instances added, in creation order.
    pub inserted: Vec<InstId>,
}

impl<'t, 'a> Applier<'t, 'a> {
    pub(crate) fn new(
        txn: &'t mut Txn<'a>,
        kit: Kit,
        namer: Namer,
        mods: Vec<ModRef>,
    ) -> Applier<'t, 'a> {
        Applier {
            txn,
            kit,
            namer,
            mods,
            memo: HashMap::new(),
            inserted: Vec::new(),
        }
    }

    /// Tells the applier the net of the top module that carries `sig` (a port net).
    pub(crate) fn set_top(&mut self, sig: Sig, net: NetId) {
        self.memo.insert((0, sig), net);
    }

    pub(crate) fn design(&self) -> &Design {
        self.txn.design()
    }

    /// A new scalar net in module row `mi`.
    pub(crate) fn new_net(&mut self, mi: usize) -> Result<(String, NetId), Diagnostic> {
        let m = self.mods[mi].id;
        let name = self.namer.net(m)?;
        let net = self.txn.add_net(craft_db::ROOT_SCOPE, &name, m)?;
        Ok((name, net))
    }

    /// The net that carries `sig` in module row `mi`: a port of the module, punched through
    /// every module on the way from the top, or the output of an inverter.
    pub(crate) fn sig(&mut self, mi: usize, sig: Sig) -> Result<NetId, Diagnostic> {
        if let Some(&n) = self.memo.get(&(mi, sig)) {
            return Ok(n);
        }
        let net = if sig.inverted() {
            let input = self.sig(mi, sig.base())?;
            self.inverter(mi, input)?
        } else {
            let Some((pm, inst)) = self.mods[mi].parent else {
                return Err(Diagnostic::new(
                    INTERNAL,
                    "the test signal has no net in the top module",
                ));
            };
            let outer = self.sig(pm, sig)?;
            let (name, inner) = self.new_net(mi)?;
            let port = self
                .txn
                .add_port(self.mods[mi].id, &name, None, PortDir::Input)?;
            self.txn.connect_port(port, Some(inner))?;
            let pin = self.txn.add_pin(inst, &name)?;
            self.txn.connect(pin, Some(outer))?;
            inner
        };
        self.memo.insert((mi, sig), net);
        Ok(net)
    }

    /// An inverter in module row `mi` on `input`; the net of its output.
    fn inverter(&mut self, mi: usize, input: NetId) -> Result<NetId, Diagnostic> {
        let Some(inv) = self.kit.inv else {
            return Err(Diagnostic::new(
                NO_CELL,
                "the libraries have no usable inverter, which the complement of a test signal needs",
            ));
        };
        let (_, out) = self.new_net(mi)?;
        let m = self.mods[mi].id;
        // The cell serves a test signal, not a cell of the design, so there is no scope to take
        // from one: it stays in the top scope of the hierarchy record (bare `g<k>`).
        let name = self.namer.inst(m)?;
        let inst =
            self.txn
                .add_inst(craft_db::ROOT_SCOPE, &name, m, MasterRef::LibCell(inv.cell))?;
        self.inserted.push(inst);
        let (pi, po) = {
            let libs = self.txn.design().libs.as_deref();
            let master = libs.map(|l| l.master(inv.cell));
            let n = |ix: u16| master.map(|m| m.pins[usize::from(ix)].name.clone());
            (n(inv.input), n(inv.output))
        };
        let (Some(pi), Some(po)) = (pi, po) else {
            return Err(Diagnostic::new(NO_CELL, "the design has no libraries"));
        };
        let a = self.txn.add_pin(inst, &pi)?;
        self.txn.connect(a, Some(input))?;
        let b = self.txn.add_pin(inst, &po)?;
        self.txn.connect(b, Some(out))?;
        Ok(out)
    }

    /// The chain from the top to module row `mi`: rows from 0 to `mi`.
    fn path(&self, mut mi: usize) -> Vec<usize> {
        let mut v = vec![mi];
        while let Some((p, _)) = self.mods[mi].parent {
            v.push(p);
            mi = p;
        }
        v.reverse();
        v
    }

    /// Carries `net` of module row `from` to module row `to`: out through ports of the modules
    /// up to the common parent, then in through ports of the modules down to `to`. Each
    /// boundary gets a port of its own, a pin on the instance and a net in the other module.
    pub(crate) fn move_net(
        &mut self,
        from: usize,
        net: NetId,
        to: usize,
    ) -> Result<NetId, Diagnostic> {
        if from == to {
            return Ok(net);
        }
        let (a, b) = (self.path(from), self.path(to));
        let k = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let mut cur = net;
        for i in (k..a.len()).rev() {
            let m = a[i];
            let Some((pm, inst)) = self.mods[m].parent else {
                break;
            };
            let name = self.namer.net(self.mods[m].id)?;
            let port = self
                .txn
                .add_port(self.mods[m].id, &name, None, PortDir::Output)?;
            self.txn.connect_port(port, Some(cur))?;
            let (_, outer) = self.new_net(pm)?;
            let pin = self.txn.add_pin(inst, &name)?;
            self.txn.connect(pin, Some(outer))?;
            cur = outer;
        }
        for &c in &b[k..] {
            let Some((_, inst)) = self.mods[c].parent else {
                break;
            };
            let (name, inner) = self.new_net(c)?;
            let port = self
                .txn
                .add_port(self.mods[c].id, &name, None, PortDir::Input)?;
            self.txn.connect_port(port, Some(inner))?;
            let pin = self.txn.add_pin(inst, &name)?;
            self.txn.connect(pin, Some(cur))?;
            cur = inner;
        }
        Ok(cur)
    }

    /// The pin of a slot, added to the instance when it has none.
    pub(crate) fn pin(&mut self, s: &Slot) -> Result<PinId, Diagnostic> {
        match s.pin {
            Some(p) => Ok(p),
            None => Ok(self.txn.add_pin(s.inst, &s.name)?),
        }
    }

    /// The net on the scan out pin of a cell, in its module: the net already there, or a new
    /// one (and the pin, when the instance has none).
    pub(crate) fn out_net(&mut self, c: &CellPlan) -> Result<(PinId, NetId), Diagnostic> {
        let pin = self.pin(&c.so)?;
        if let Some(n) = *self.txn.design().pins.net.get(pin.raw()) {
            return Ok((pin, n));
        }
        let (_, net) = self.new_net(c.mi)?;
        self.txn.connect(pin, Some(net))?;
        Ok((pin, net))
    }

    /// Wires the scan in of a cell to `net` (a net of the module of the cell) and its scan
    /// enable pins; the pin of the scan in.
    pub(crate) fn wire_cell(&mut self, c: &CellPlan, net: NetId) -> Result<PinId, Diagnostic> {
        let si = self.pin(&c.si)?;
        self.txn.connect(si, Some(net))?;
        for (slot, sense) in &c.se {
            let sig = match sense {
                Sense::Pos => Sig::ScanEnable,
                Sense::Neg => Sig::ScanEnableN,
            };
            let n = self.sig(c.mi, sig)?;
            let p = self.pin(slot)?;
            self.txn.connect(p, Some(n))?;
        }
        Ok(si)
    }
}
