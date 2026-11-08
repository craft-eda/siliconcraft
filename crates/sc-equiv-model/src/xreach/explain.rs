//! Why an x source reaches a signal: the source and one path from it, for the message of a
//! refusal ([`XReach::explain`]).
//!
//! The search runs back from the signal over the bits the analysis reached, by the edges of the
//! analysis read backwards, breadth first, so the path is a shortest one in the module. A bit of
//! the module's own sources leads to a source, or into an instance whose summary gives the bit
//! (the search goes on in the callee). A label (an input port that some instance reaches) leads
//! to the input port, and the search goes on in the first instance, by module then instance,
//! whose connection of that port is reached. Every reached bit has such a path, because the
//! analysis reached it from a source in finitely many steps.

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the analysis: module m, signal s, bit b, node or instance i"
)]

use std::collections::{BTreeMap, VecDeque};

use super::{SigState, Sources, Summary, XReach, is_source, meets};
use crate::ir::{Bit4, Dir, InstTarget, Model, Module, ModuleId, Op, SigId};

/// One step of an x path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XStep {
    /// A signal with a declared name in `module`, with the bit when the path follows bits.
    Sig {
        /// The module.
        module: String,
        /// The declared name.
        name: String,
        /// The bit, when the path follows bits (an x of the module's own sources).
        bit: Option<u32>,
    },
    /// The path passes port `port` of instance `inst` in `module`.
    Inst {
        /// The module that holds the instance.
        module: String,
        /// The instance.
        inst: String,
        /// The port of the callee.
        port: String,
    },
}

impl std::fmt::Display for XStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            XStep::Sig { module, name, bit } => {
                write!(f, "`{module}`.`{name}`")?;
                if let Some(b) = bit {
                    write!(f, " bit {b}")?;
                }
                Ok(())
            }
            XStep::Inst { module, inst, port } => {
                write!(f, "port `{port}` of instance `{inst}` in `{module}`")
            }
        }
    }
}

/// An x source that reaches a signal and one path from it to the signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XPath {
    /// The source, in words, with its module.
    pub source: String,
    /// The named signals and the instance ports on the path, source first. Signals without a
    /// declared name (the results of operators) are left out.
    pub steps: Vec<XStep>,
}

/// The most steps [`XPath`] prints: the first and the last half of them.
const SHOWN_STEPS: usize = 24;

impl std::fmt::Display for XPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the x source is {}", self.source)?;
        if self.steps.is_empty() {
            return Ok(());
        }
        f.write_str(", on the path ")?;
        let n = self.steps.len();
        let half = SHOWN_STEPS / 2;
        for (k, s) in self.steps.iter().enumerate() {
            if n > SHOWN_STEPS && k >= half && k < n - half {
                if k == half {
                    write!(f, " -> ({} more)", n - SHOWN_STEPS)?;
                }
                continue;
            }
            if k > 0 {
                f.write_str(" -> ")?;
            }
            write!(f, "{s}")?;
        }
        Ok(())
    }
}

/// What drives a signal.
#[derive(Clone, Copy, Debug)]
enum Drv {
    Node(usize),
    Reg(usize),
    Latch(usize),
    Gate(usize),
    /// An output connection: instance, connection.
    InstOut(usize, usize),
    /// An input port, by index among the input ports.
    InPort(usize),
}

fn drivers(m: &Module) -> Vec<Vec<Drv>> {
    let mut d: Vec<Vec<Drv>> = vec![Vec::new(); m.sigs.len()];
    let mut push = |s: SigId, v: Drv| {
        if let Some(x) = d.get_mut(s.index()) {
            x.push(v);
        }
    };
    for (j, p) in m.ports.iter().filter(|p| p.dir == Dir::In).enumerate() {
        push(p.sig, Drv::InPort(j));
    }
    for (i, n) in m.nodes.iter().enumerate() {
        push(n.out, Drv::Node(i));
    }
    for (i, r) in m.regs.iter().enumerate() {
        push(r.q, Drv::Reg(i));
    }
    for (i, l) in m.latches.iter().enumerate() {
        push(l.q, Drv::Latch(i));
    }
    for (i, g) in m.clock_gates.iter().enumerate() {
        push(g.gclk, Drv::Gate(i));
    }
    for (i, inst) in m.insts.iter().enumerate() {
        for (k, c) in inst.conns.iter().enumerate() {
            if c.dir == Dir::Out {
                push(c.sig, Drv::InstOut(i, k));
            }
        }
    }
    d
}

/// The end of a search inside one module.
enum End {
    /// A source of the module, in words.
    Source(String),
    /// Bit `bit` of output connection `conn` of instance `inst`, which the callee's own sources
    /// reach.
    Descend { inst: usize, conn: usize, bit: u32 },
    /// Input port `j` (a label search).
    Input(usize),
}

/// A predecessor in a search: a signal bit to visit, or an end.
enum Pred {
    At(SigId, u32),
    End(End),
}

fn source_words(op: &Op) -> &'static str {
    match op {
        Op::Undriven => "an undriven net",
        Op::Free => "a free value",
        Op::Tristate { .. } => "a three-state driver",
        Op::Resolve => "a resolution of three-state drivers",
        Op::Div { .. } | Op::Mod { .. } => {
            "a division or remainder whose divisor is not a nonzero two-valued constant"
        }
        Op::DynSlice { .. } => "a dynamic slice whose index may fall outside the value",
        _ => "an operator",
    }
}

/// The search in one module.
struct Search<'a> {
    m: &'a Module,
    st: &'a [SigState],
    sums: &'a [Option<Summary>],
    drv: Vec<Vec<Drv>>,
    producer: Vec<u32>,
    sources: Sources,
}

impl Search<'_> {
    fn first_bit(&self, s: SigId) -> Option<u32> {
        let st = self.st.get(s.index())?;
        st.x.iter()
            .position(|x| *x)
            .and_then(|b| u32::try_from(b).ok())
    }

    fn reached(&self, s: SigId, b: u32) -> bool {
        self.st
            .get(s.index())
            .and_then(|st| st.x.get(b as usize))
            .copied()
            .unwrap_or(false)
    }

    fn has_label(&self, s: SigId, j: usize) -> bool {
        self.st
            .get(s.index())
            .and_then(|st| st.labels.get(j / 64))
            .is_some_and(|w| w & (1 << (j % 64)) != 0)
    }

    fn any(&self, s: SigId, out: &mut Vec<Pred>) {
        if let Some(b) = self.first_bit(s) {
            out.push(Pred::At(s, b));
        }
    }

    fn bit(&self, s: SigId, b: u32, out: &mut Vec<Pred>) {
        if self.reached(s, b) {
            out.push(Pred::At(s, b));
        }
    }

    /// The input connections of instance `i` that the summary of its callee ties to output
    /// `port`, and the callee inputs tied to it that the instance leaves unbound.
    fn tied_inputs(&self, i: usize, port: &str) -> (Vec<SigId>, Vec<String>) {
        let inst = &self.m.insts[i];
        let InstTarget::Module(c) = &inst.target else {
            return (Vec::new(), Vec::new());
        };
        let Some(Some(sum)) = self.sums.get(c.index()) else {
            return (Vec::new(), Vec::new());
        };
        let Some((_, deps)) = sum.out.get(port) else {
            return (Vec::new(), Vec::new());
        };
        let has = |j: usize| deps.get(j / 64).is_some_and(|w| w & (1 << (j % 64)) != 0);
        let mut bound = Vec::new();
        let mut unbound = Vec::new();
        for (name, &j) in &sum.inputs {
            if !has(j) {
                continue;
            }
            match inst
                .conns
                .iter()
                .find(|c| c.dir == Dir::In && c.port == *name)
            {
                Some(c) => bound.push(c.sig),
                None => unbound.push(name.clone()),
            }
        }
        (bound, unbound)
    }

    fn node_preds(&self, i: usize, b: u32, out: &mut Vec<Pred>) {
        let m = self.m;
        let n = &m.nodes[i];
        let width = |a: &SigId| m.sigs.get(a.index()).map_or(0, |x| x.width);
        match &n.op {
            Op::Const(bits) => {
                if self.sources == Sources::All
                    && matches!(bits.bits().get(b as usize), Some(Bit4::X | Bit4::Z))
                {
                    out.push(Pred::End(End::Source(
                        "an x or z bit of a constant".to_owned(),
                    )));
                }
            }
            Op::TwoState if self.sources == Sources::All => {}
            op if is_source(m, &self.producer, n, self.sources) => {
                out.push(Pred::End(End::Source(source_words(op).to_owned())));
            }
            Op::Concat => {
                let mut at = 0u32;
                for a in n.args.iter().rev() {
                    let w = width(a);
                    if b >= at && b < at.saturating_add(w) {
                        self.bit(*a, b - at, out);
                    }
                    at = at.saturating_add(w);
                }
            }
            Op::Repl(_) => {
                if let Some(a) = n.args.first() {
                    self.bit(*a, b % width(a).max(1), out);
                }
            }
            Op::Slice { lo, .. } => {
                if let Some(a) = n.args.first() {
                    self.bit(*a, b.saturating_add(*lo), out);
                }
            }
            Op::Ext { signed, .. } => {
                if let Some(a) = n.args.first() {
                    let w = width(a);
                    if b < w {
                        self.bit(*a, b, out);
                    } else if *signed && w > 0 {
                        self.bit(*a, w - 1, out);
                    }
                }
            }
            Op::Mux { .. } | Op::Select { .. } => {
                let wild = match &n.op {
                    Op::Select { wild, .. } => Some(wild),
                    _ => None,
                };
                let last = n.args.len().saturating_sub(1);
                for (k, a) in n.args.iter().enumerate() {
                    if k == 0 {
                        self.any(*a, out);
                    } else if let Some(wild) = wild
                        && k % 2 == 1
                        && k < last
                    {
                        // A label: only a reached bit that no wildcard covers is read.
                        let mask = wild.get(k / 2);
                        let read = self.st.get(a.index()).and_then(|st| {
                            st.x.iter().enumerate().position(|(i, x)| {
                                *x && mask.is_none_or(|mm| mm.get(i) != Some(&true))
                            })
                        });
                        if let Some(i) = read.and_then(|i| u32::try_from(i).ok()) {
                            out.push(Pred::At(*a, i));
                        }
                    } else {
                        self.bit(*a, b, out);
                    }
                }
            }
            _ => {
                for a in &n.args {
                    self.any(*a, out);
                }
            }
        }
    }

    fn inst_preds(&self, i: usize, k: usize, b: u32, out: &mut Vec<Pred>) {
        let inst = &self.m.insts[i];
        let port = &inst.conns[k].port;
        let sum = match &inst.target {
            InstTarget::Module(c) => self.sums.get(c.index()).and_then(Option::as_ref),
            // The outputs of a library cell are two-valued by rule: no source.
            InstTarget::Cell(_) => return,
        };
        let Some(sum) = sum else {
            out.push(Pred::End(End::Source(format!(
                "the output `{port}` of instance `{}`, whose callee is on a cycle of instances \
                 and has no summary",
                inst.name
            ))));
            return;
        };
        let Some((bits, _)) = sum.out.get(port) else {
            out.push(Pred::End(End::Source(format!(
                "the connection `{port}` of instance `{}`, which the callee does not pair",
                inst.name
            ))));
            return;
        };
        if bits.get(b as usize).copied().unwrap_or(false) {
            out.push(Pred::End(End::Descend {
                inst: i,
                conn: k,
                bit: b,
            }));
        }
        let (bound, unbound) = self.tied_inputs(i, port);
        for p in unbound {
            out.push(Pred::End(End::Source(format!(
                "the input `{p}` that instance `{}` leaves unbound",
                inst.name
            ))));
        }
        for s in bound {
            self.any(s, out);
        }
    }

    /// The predecessors of bit `b` of `s` on the paths of the module's own sources.
    fn own_preds(&self, s: SigId, b: u32) -> Vec<Pred> {
        let m = self.m;
        let mut out = Vec::new();
        let drv = self.drv.get(s.index()).map_or(&[][..], Vec::as_slice);
        if drv.is_empty() && self.sources == Sources::All {
            out.push(Pred::End(End::Source(
                "a signal that nothing drives".to_owned(),
            )));
        }
        for d in drv {
            match *d {
                Drv::Node(i) => self.node_preds(i, b, &mut out),
                Drv::Reg(i) => {
                    let r = &m.regs[i];
                    let x_init = r.init.as_ref().is_some_and(|v| {
                        matches!(v.bits().get(b as usize), Some(Bit4::X | Bit4::Z))
                    });
                    if x_init && self.sources == Sources::All {
                        out.push(Pred::End(End::Source(format!(
                            "an x or z bit of the initial value of register `{}`",
                            r.name
                        ))));
                    }
                    if self.sources == Sources::All
                        && r.sync_rst.as_ref().is_some_and(|(_, v)| !v.is_two_valued())
                    {
                        out.push(Pred::End(End::Source(format!(
                            "the synchronous reset value of register `{}`, which has an x or z \
                             bit",
                            r.name
                        ))));
                    }
                    self.bit(r.d, b, &mut out);
                    let controls = [
                        Some(r.clk),
                        r.en,
                        r.sync_rst.as_ref().map(|x| x.0),
                        r.async_rst.as_ref().map(|x| x.0),
                        r.async_rst.as_ref().map(|x| x.2),
                    ];
                    for c in controls.into_iter().flatten() {
                        self.any(c, &mut out);
                    }
                }
                Drv::Latch(i) => {
                    self.any(m.latches[i].d, &mut out);
                    self.any(m.latches[i].en, &mut out);
                }
                Drv::Gate(i) => {
                    let g = &m.clock_gates[i];
                    for c in [g.clk, g.en, g.te] {
                        self.any(c, &mut out);
                    }
                }
                Drv::InstOut(i, k) => self.inst_preds(i, k, b, &mut out),
                Drv::InPort(_) => {}
            }
        }
        out
    }

    /// The predecessors of `s` on the paths of label `j` (input port `j`).
    fn label_preds(&self, s: SigId, j: usize) -> Vec<Pred> {
        let m = self.m;
        let mut args: Vec<SigId> = Vec::new();
        let mut out = Vec::new();
        for d in self.drv.get(s.index()).map_or(&[][..], Vec::as_slice) {
            match *d {
                Drv::Node(i) => {
                    let n = &m.nodes[i];
                    if !(matches!(n.op, Op::Const(_))
                        || (self.sources == Sources::All && matches!(n.op, Op::TwoState)))
                    {
                        args.extend(n.args.iter().copied());
                    }
                }
                Drv::Reg(i) => {
                    let r = &m.regs[i];
                    let all = [
                        Some(r.d),
                        Some(r.clk),
                        r.en,
                        r.sync_rst.as_ref().map(|x| x.0),
                        r.async_rst.as_ref().map(|x| x.0),
                        r.async_rst.as_ref().map(|x| x.2),
                    ];
                    args.extend(all.into_iter().flatten());
                }
                Drv::Latch(i) => args.extend([m.latches[i].d, m.latches[i].en]),
                Drv::Gate(i) => {
                    let g = &m.clock_gates[i];
                    args.extend([g.clk, g.en, g.te]);
                }
                Drv::InstOut(i, k) => {
                    args.extend(self.tied_inputs(i, &m.insts[i].conns[k].port).0);
                }
                Drv::InPort(p) => {
                    if p == j {
                        out.push(Pred::End(End::Input(j)));
                    }
                }
            }
        }
        out.extend(
            args.into_iter()
                .filter(|a| self.has_label(*a, j))
                .map(|a| Pred::At(a, 0)),
        );
        out
    }

    /// A breadth-first search back from `start`: the signal bits from the end to `start`, and
    /// the end. `label` is `None` for the module's own sources, else the input port.
    fn search(
        &self,
        start: (SigId, u32),
        label: Option<usize>,
    ) -> Option<(Vec<(SigId, u32)>, End)> {
        let key = |s: SigId, b: u32| (s.0, b);
        // The next bit towards `start` of each visited bit (`start` points to itself).
        let mut toward: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        let mut queue = VecDeque::new();
        toward.insert(key(start.0, start.1), key(start.0, start.1));
        queue.push_back(start);
        while let Some((s, b)) = queue.pop_front() {
            let preds = match label {
                None => self.own_preds(s, b),
                Some(j) => self.label_preds(s, j),
            };
            for p in preds {
                match p {
                    Pred::End(e) => {
                        let mut path = vec![(s, b)];
                        let mut at = key(s, b);
                        while let Some(&next) = toward.get(&at) {
                            if next == at {
                                break;
                            }
                            path.push((SigId(next.0), next.1));
                            at = next;
                        }
                        return Some((path, e));
                    }
                    Pred::At(a, ab) => {
                        if let std::collections::btree_map::Entry::Vacant(v) =
                            toward.entry(key(a, ab))
                        {
                            v.insert(key(s, b));
                            queue.push_back((a, ab));
                        }
                    }
                }
            }
        }
        None
    }
}

/// Where the search stands: a reached bit of the module's own sources, or a signal with a
/// reached label.
enum At {
    Own(usize, SigId, u32),
    Label(usize, SigId, usize),
}

impl XReach {
    /// An x source that reaches `sig` of module `m` and one path from it, for the message of a
    /// refusal. `None` when no source reaches `sig` (or `model` is not the model analysed).
    /// Cost: a search back from `sig` over the reached bits of each module on the path, so at
    /// most the bits of those modules.
    #[must_use]
    pub fn explain(&self, model: &Model, m: ModuleId, sig: SigId) -> Option<XPath> {
        let mut at = self.start(m.index(), sig)?;
        // The steps from `sig` back to the source.
        let mut back: Vec<XStep> = Vec::new();
        for _ in 0..=2 * model.modules.len() + 2 {
            let (mi, path, end) = match at {
                At::Own(mi, s, b) => {
                    let (path, end) = self.searcher(model, mi)?.search((s, b), None)?;
                    (mi, path, end)
                }
                At::Label(mi, s, j) => {
                    let (path, end) = self.searcher(model, mi)?.search((s, 0), Some(j))?;
                    (mi, path, end)
                }
            };
            let module = model.modules.get(mi)?;
            let own = matches!(at, At::Own(..));
            // `path` runs from the end to the start; `back` runs from `sig` to the source.
            for (s, b) in path.iter().rev() {
                if let Some(n) = module.sigs.get(s.index()).and_then(|x| x.name.as_ref()) {
                    back.push(XStep::Sig {
                        module: module.name.clone(),
                        name: n.to_string(),
                        bit: own.then_some(*b),
                    });
                }
            }
            match end {
                End::Source(words) => {
                    back.reverse();
                    return Some(XPath {
                        source: format!("{words} in `{}`", module.name),
                        steps: back,
                    });
                }
                End::Descend { inst, conn, bit } => {
                    let i = module.insts.get(inst)?;
                    let c = i.conns.get(conn)?;
                    back.push(XStep::Inst {
                        module: module.name.clone(),
                        inst: i.name.clone(),
                        port: c.port.clone(),
                    });
                    let InstTarget::Module(callee) = &i.target else {
                        return None;
                    };
                    let p = model
                        .modules
                        .get(callee.index())?
                        .ports
                        .iter()
                        .find(|p| p.dir == Dir::Out && p.name.to_string() == c.port)?;
                    at = At::Own(callee.index(), p.sig, bit);
                }
                End::Input(j) => {
                    let port = module
                        .ports
                        .iter()
                        .filter(|p| p.dir == Dir::In)
                        .nth(j)?
                        .name
                        .to_string();
                    let Some((p, inst, s)) = self.parent_of(model, mi, &port) else {
                        back.reverse();
                        return Some(XPath {
                            source: format!(
                                "the input `{port}` of `{}`, which an instance leaves unbound \
                                 or nothing instantiates",
                                module.name
                            ),
                            steps: back,
                        });
                    };
                    let pm = model.modules.get(p)?;
                    back.push(XStep::Inst {
                        module: pm.name.clone(),
                        inst: pm.insts.get(inst)?.name.clone(),
                        port,
                    });
                    at = self.start(p, s)?;
                }
            }
        }
        None
    }

    /// Where a search for `s` of module `mi` starts: its first bit the module's own sources
    /// reach, else its first label that some instance reaches.
    fn start(&self, mi: usize, s: SigId) -> Option<At> {
        let st = self.mods.get(mi)?.sigs.get(s.index())?;
        if st.count > 0 {
            let b = st.x.iter().position(|x| *x)?;
            return Some(At::Own(mi, s, u32::try_from(b).ok()?));
        }
        let r = self.reached_inputs.get(mi)?;
        let j = st
            .labels
            .iter()
            .zip(r)
            .enumerate()
            .find_map(|(w, (a, b))| {
                let both = a & b;
                (both != 0).then(|| w * 64 + both.trailing_zeros() as usize)
            })?;
        Some(At::Label(mi, s, j))
    }

    fn searcher<'a>(&'a self, model: &'a Model, mi: usize) -> Option<Search<'a>> {
        let m = model.modules.get(mi)?;
        let mut producer = vec![u32::MAX; m.sigs.len()];
        for (i, n) in m.nodes.iter().enumerate() {
            if let Some(p) = producer.get_mut(n.out.index()) {
                *p = u32::try_from(i).unwrap_or(u32::MAX);
            }
        }
        Some(Search {
            m,
            st: &self.mods.get(mi)?.sigs,
            sums: &self.sums,
            drv: drivers(m),
            producer,
            sources: self.sources,
        })
    }

    /// The first instance of module `mi` (by module, then instance) whose connection of input
    /// `port` an x source reaches: the parent, the instance and the connected signal. `None`
    /// when none is: an instance leaves the port unbound, or nothing instantiates `mi`.
    fn parent_of(&self, model: &Model, mi: usize, port: &str) -> Option<(usize, usize, SigId)> {
        for (p, pm) in model.modules.iter().enumerate() {
            let (Some(st), Some(r)) = (self.mods.get(p), self.reached_inputs.get(p)) else {
                continue;
            };
            for (i, inst) in pm.insts.iter().enumerate() {
                if !matches!(&inst.target, InstTarget::Module(c) if c.index() == mi) {
                    continue;
                }
                let Some(c) = inst
                    .conns
                    .iter()
                    .find(|c| c.dir == Dir::In && c.port == port)
                else {
                    continue;
                };
                if st
                    .sigs
                    .get(c.sig.index())
                    .is_some_and(|s| s.count > 0 || meets(&s.labels, r))
                {
                    return Some((p, i, c.sig));
                }
            }
        }
        None
    }
}
