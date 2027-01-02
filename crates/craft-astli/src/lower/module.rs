//! Building one Word module from one module of `astli`.

use std::collections::{BTreeMap, BTreeSet};

use astli_ir::{
    Binary, Bits as PartBits, Connection, Direction, Edge, Instance, Link, Module, Node, NodeKind,
    Of, Op, Part, SignalId, Source, ValueId as Value, What,
};
use astli_sema::{Bit, SymbolKind};
use craft_api::diag::{Diagnostic, Location};
use craft_frontend::cells::{CellPort, Cells, Dir, Standing};
use craft_word::fold::{Decided, Operand, decide};
use craft_word::{
    Bits, OpId, OpKind, OpSpec, Pred, Reset, ResetKind, SrcSpan, Ty, ValueId, WModuleId, WordIr,
    select_decode_under,
};

use super::Build;
use super::names::{self, Leaf};
use super::slices::{self, Form, Needed, Run};
use super::wires::{Pads, Wires};
use crate::{DEFAULT, Failure, Finding, IGNORED, Severity, UNDRIVEN};

/// A port of a built module: a leaf of a signal of `astli`.
struct PortLeaf {
    /// The signal, as a connection names it.
    port: Box<str>,
    low: u64,
    width: u32,
}

/// A built module with its ports in the order of the Word IR.
pub(super) struct Interface {
    pub(super) module: WModuleId,
    inputs: Vec<PortLeaf>,
    outputs: Vec<PortLeaf>,
    pub(super) pads: Pads,
    /// Whether it stands for a library cell.
    pub(super) is_cell: bool,
}

impl Interface {
    /// The place of the port `name` of a cell among its outputs or its inputs.
    pub(super) fn place(&self, name: &str, is_output: bool) -> Option<u32> {
        let leaves = if is_output {
            &self.outputs
        } else {
            &self.inputs
        };
        let at = leaves.iter().position(|leaf| *leaf.port == *name)?;
        u32::try_from(at).ok()
    }
}

/// A run of bits of a signal and what drives it.
struct Piece {
    low: u64,
    end: u64,
    /// A placeholder or an input; `None` for bits that nothing drives, until they are read.
    value: Option<ValueId>,
}

/// What stands for a driver until its value is made: the width and the placeholder of each piece
/// that it drives, in the order of the driver.
type Holes = Vec<(u64, ValueId)>;

struct Body<'b, 'a> {
    build: &'b mut Build<'a>,
    md: &'b Module,
    m: WModuleId,
    /// Per signal, from the lowest bit up without a gap.
    pieces: Vec<Vec<Piece>>,
    /// The value of each run that is made.
    made: BTreeMap<(usize, Run), ValueId>,
    /// The select made for each list of conditions, and whether the source calls them `unique`,
    /// if at most one of them is taken to be 1.
    selects: BTreeMap<(Vec<ValueId>, bool), Option<ValueId>>,
    /// The value of each placeholder of this module.
    drivers: BTreeMap<ValueId, ValueId>,
    /// What is on a pad wire and has no value.
    wires: Wires,
    /// The op of each instance, those of an array one by one.
    instances: Vec<Option<OpId>>,
}

type Made<T> = Result<T, Failure>;

/// The bits of a value that is made of constants only, the lowest first; an undefined bit is
/// `None`. A value of `astli` comes after those it is made of, and the walk goes to each operand
/// at most once for each use of its bits.
pub(super) fn constant(md: &Module, value: Value) -> Option<Vec<Option<bool>>> {
    let mut out = Vec::new();
    // The runs that are left, the lowest on top, and whether they are inverted.
    let mut todo = vec![(value, (0, md[value].width), false)];
    while let Some((value, (low, width), inverted)) = todo.pop() {
        match &md[value].op {
            Op::Constant(bits) => {
                for at in low..low + width {
                    let bit = bits.bit(u32::try_from(at).ok()?);
                    out.push(Some((bit == Bit::One) != inverted));
                }
            }
            Op::Undef => out.extend((0..width).map(|_| None)),
            Op::Not(of) => todo.push((*of, (low, width), !inverted)),
            Op::Extract { of, low: at } => todo.push((*of, (at + low, width), inverted)),
            Op::Concat(parts) => {
                let under = slices::under(md, parts, (low, width));
                todo.extend(under.into_iter().rev().map(|(of, run)| (of, run, inverted)));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A word as an array of rows.
struct Rows {
    count: u32,
    width: u32,
}

/// The rows of `row` bits that `of` is made of. `None` where it is no whole number of them. One
/// row alone is an array too, so that nothing depends on the index of a FIFO of one entry.
fn rows(md: &Module, of: Value, row: u64) -> Option<Rows> {
    let all = md[of].width;
    if row == 0 || !all.is_multiple_of(row) {
        return None;
    }
    Some(Rows {
        count: u32::try_from(all / row).ok()?,
        width: u32::try_from(row).ok()?,
    })
}

/// Whether a concatenation is an extension, which `astli` has no op for: the op, and how many
/// parts are above the value that is extended. They are copies of the top bit of the part below
/// them, each alone or several as one part (`{{8{a[7]}}, a}`), or one constant 0. Copies of a
/// constant 0, as from `$signed({1'b0, x})`, are both and stay signed: a product takes one kind of
/// extension for both factors, and the other one is signed there.
fn extension(md: &Module, parts: &[Value]) -> Option<(OpKind, usize)> {
    let first = repeated(md, *parts.first()?);
    let copies = parts
        .iter()
        .take_while(|part| repeated(md, **part) == first)
        .count();
    let zero = is_zero(md, first);
    if parts.len() > 1 && zero && copies == 1 {
        return Some((OpKind::Zext, 1));
    }
    let below = *parts.get(copies)?;
    if is_top_bit(md, first, below) {
        return Some((OpKind::Sext, copies));
    }
    zero.then_some((OpKind::Zext, 1))
}

/// What `part` is copies of: the part itself where it is no concatenation of one value alone.
fn repeated(md: &Module, part: Value) -> Value {
    match &md[part].op {
        Op::Concat(parts) if parts.windows(2).all(|two| two[0] == two[1]) => {
            parts.first().copied().unwrap_or(part)
        }
        _ => part,
    }
}

fn is_zero(md: &Module, value: Value) -> bool {
    constant(md, value).is_some_and(|bits| bits.iter().all(|bit| *bit == Some(false)))
}

/// Whether `bit` is the top bit of `of`, as a part of it, as the first part that it is made of
/// or as a constant 0 of its own.
fn is_top_bit(md: &Module, bit: Value, mut of: Value) -> bool {
    if md[bit].width != 1 {
        return false;
    }
    loop {
        if bit == of || is_zero(md, bit) && is_zero(md, of) {
            return true;
        }
        let is_top = match (&md[bit].op, &md[of].op) {
            (Op::Extract { of: whole, low }, _) if *whole == of => low + 1 == md[of].width,
            (Op::Extract { of: a, low: i }, Op::Extract { of: b, low: j }) if a == b => {
                *i == j + md[of].width - 1
            }
            (Op::Read { signal: a, low: i }, Op::Read { signal: b, low: j }) if a == b => {
                *i == j + md[of].width - 1
            }
            _ => false,
        };
        if is_top {
            return true;
        }
        match &md[of].op {
            Op::Concat(parts) => match parts.first() {
                Some(first) => of = *first,
                None => return false,
            },
            _ => return false,
        }
    }
}

/// A width of the Word IR. One that does not fit is given to the Word IR, which refuses it.
fn width(width: u64) -> u32 {
    u32::try_from(width).unwrap_or(u32::MAX)
}

/// The words of `count` bits.
fn words(count: u32, bit: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut words = vec![0u32; count.div_ceil(32) as usize];
    for at in (0..count).filter(|at| bit(*at)) {
        words[(at / 32) as usize] |= 1 << (at % 32);
    }
    words
}

/// Builds `md` as the module `name`.
///
/// # Errors
///
/// [`Failure::Pads`], before anything is built, and [`Failure::Word`].
pub(super) fn build(build: &mut Build<'_>, md: &Module, name: &str) -> Made<Interface> {
    let wires = Wires::of(build.read, md, &build.interfaces).map_err(Failure::Pads)?;
    let m = build.ir.add_module(name).map_err(Failure::Word)?;
    let mut body = Body {
        build,
        md,
        m,
        pieces: md.signals.iter().map(|_| Vec::new()).collect(),
        made: BTreeMap::new(),
        selects: BTreeMap::new(),
        drivers: BTreeMap::new(),
        wires,
        instances: Vec::new(),
    };
    let inputs = body.inputs()?;
    let nodes = body.hold_nodes(&cuts(md), &read_latches(md))?;
    let instances = body.hold_instances()?;
    body.close_signals()?;
    body.values(&nodes)?;
    for (node, holes) in md.nodes.iter().zip(&nodes) {
        body.node(node, holes)?;
    }
    for (at, holes) in instances.iter().enumerate() {
        body.instance(at, holes)?;
    }
    let outputs = body.outputs()?;
    body.settle()?;
    let Body {
        wires, instances, ..
    } = body;
    let pads = wires.write((&mut build.ir, m), md, &instances);
    build.pads.extend(wires.notes);
    Ok(Interface {
        module: m,
        inputs,
        outputs,
        pads: pads.map_err(Failure::Word)?,
        is_cell: false,
    })
}

/// The library module of `cell`, which `md` stands for: a module of definition `name`.
pub(super) fn cell(
    build: &mut Build<'_>,
    md: &Module,
    name: &str,
    cell: &str,
    cells: &mut Cells<'_>,
) -> Result<Interface, Diagnostic> {
    let design = build.read.elaboration.design();
    let declared = build
        .read
        .place(md.definition.file, design.symbol(md.definition).name.span);
    let of = Standing {
        module: name,
        cell,
        at: &Location::Span {
            file: declared.path,
            start: declared.start.into(),
            end: declared.end.into(),
        },
    };
    let mut ports = Vec::with_capacity(md.ports.len());
    // The name of each port of `md` as a connection names it.
    let mut signals = Vec::with_capacity(md.ports.len());
    for port in &md.ports {
        let signal = &md[port.signal];
        let declared = design.symbol(signal.declared);
        let name = &declared.name.text;
        if !matches!(declared.kind, SymbolKind::Port(_)) {
            return Err(of.unpacked(&signal.name, "a signal of an interface"));
        }
        let packed = match &signal.ty {
            astli_sema::Ty::Packed(packed) => packed,
            astli_sema::Ty::Struct(_) => return Err(of.unpacked(name, "an unpacked struct")),
            astli_sema::Ty::Array(_) => return Err(of.unpacked(name, "an unpacked array")),
            other => return Err(of.unpacked(name, &format!("a `{other}`"))),
        };
        of.check_ranges(name, &names::dims(packed), u64::from(packed.width))?;
        let dir = match port.direction {
            Direction::Input => Dir::In,
            Direction::Output => Dir::Out,
            Direction::Inout | Direction::Ref => Dir::InOut,
        };
        signals.push(signal.name.clone());
        ports.push(CellPort {
            name: name.to_string(),
            dir,
            width: packed.width,
        });
    }
    // The ports of the library module, which may be in another order than those of `md` and
    // have outputs and pads that `md` leaves out; connections find them by name.
    let (made, at) = cells.black_box(&mut build.ir, of, ports)?;
    let mut names: Vec<Box<str>> = made.ports.iter().map(|p| p.name.as_str().into()).collect();
    for (k, signal) in at.into_iter().zip(signals) {
        names[k] = signal;
    }
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
    let mut pads = Pads::new();
    for (port, name) in made.ports.iter().zip(names) {
        let leaf = PortLeaf {
            port: name,
            low: 0,
            width: port.width,
        };
        match port.dir {
            Dir::In => inputs.push(leaf),
            Dir::Out => outputs.push(leaf),
            Dir::InOut => {
                let at = u32::try_from(pads.len()).unwrap_or(u32::MAX);
                pads.insert(leaf.port, (at, None));
            }
        }
    }
    Ok(Interface {
        module: made.word,
        inputs,
        outputs,
        pads,
        is_cell: true,
    })
}

/// The one value that none of `hits` tests for, and the value they all test: `None` unless each
/// of them is an `==` with a constant, or an `or` of such, on the same value, and one is left.
/// `astli` gives the last item of a `case` that names every value no condition, and its own one
/// says more than that no other holds: what the item computes may test for the same value.
fn left(ir: &WordIr, hits: &[ValueId]) -> Option<(ValueId, Bits)> {
    let (mut of, mut tested, mut seen) = (None, BTreeSet::new(), BTreeSet::new());
    let mut todo = hits.to_vec();
    while let Some(hit) = todo.pop() {
        if !seen.insert(hit) {
            continue;
        }
        let op = ir.value_op(hit);
        let args = ir.op_args(op);
        match (ir.op_kind(op), &args[..]) {
            (OpKind::Or, _) => todo.extend(args),
            (OpKind::Icmp, &[a, b]) if ir.icmp_pred(op) == Some(Pred::Eq) => {
                let by = ir.value_op(b);
                if ir.op_kind(by) != OpKind::Const || *of.get_or_insert(a) != a {
                    return None;
                }
                let &[word] = ir.const_bits(by).words() else {
                    return None;
                };
                tested.insert(word);
            }
            _ => return None,
        }
    }
    let of = of?;
    let width = ir.value_width(of);
    let count = 1u32.checked_shl(width)?;
    if usize::try_from(count - 1).ok()? != tested.len() {
        return None;
    }
    let value = (0..count).find(|value| !tested.contains(value))?;
    Some((of, Bits::from_u64(width, u64::from(value)).ok()?))
}

/// Per signal, the bits where a read begins or ends.
fn cuts(md: &Module) -> Vec<BTreeSet<u64>> {
    let mut cuts = vec![BTreeSet::new(); md.signals.len()];
    for value in &md.values {
        if let Op::Read { signal, low } = value.op {
            cuts[signal.index()].extend([low, low + value.width]);
        }
    }
    cuts
}

/// Per signal, whether every bit of it comes from a register or from an input: none of its bits
/// depends on another one of them through logic of the module.
fn held(md: &Module) -> Vec<bool> {
    let mut held = vec![true; md.signals.len()];
    for node in &md.nodes {
        if matches!(node.kind, NodeKind::Assign(_) | NodeKind::Latch { .. }) {
            for part in &node.uses.writes {
                held[part.signal.index()] = false;
            }
        }
    }
    let connections = md.instances.iter().flat_map(|i| &i.connections);
    for connection in connections {
        if let Link::Out(parts) = &connection.link {
            for part in parts {
                held[part.signal.index()] = false;
            }
        }
    }
    for port in &md.ports {
        if matches!(port.direction, Direction::Inout | Direction::Ref) {
            held[port.signal.index()] = false;
        }
    }
    held
}

/// Per node, whether it is a latch whose bits something reads. A variable that a combinational
/// process reads only after it writes it holds a value that nothing sees, so it is no latch: the
/// same reading as that of the lowering of the exchange. Each value is visited once.
fn read_latches(md: &Module) -> Vec<bool> {
    let mut latches: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut todo = Vec::new();
    for (at, node) in md.nodes.iter().enumerate() {
        match &node.kind {
            NodeKind::Assign(value) => todo.push(*value),
            NodeKind::Reg {
                clock,
                enable,
                data,
                reset,
                ..
            } => {
                todo.extend([*clock, *data]);
                todo.extend(*enable);
                todo.extend(reset.map(|r| r.signal));
            }
            NodeKind::Latch { .. } => {
                for part in &node.uses.writes {
                    latches.entry(part.signal.index()).or_default().push(at);
                }
            }
            NodeKind::Opaque(_) | NodeKind::Simulation => {}
        }
    }
    let mut read = vec![false; md.nodes.len()];
    if latches.is_empty() {
        return read;
    }
    let connections = md.instances.iter().flat_map(|i| &i.connections);
    todo.extend(connections.filter_map(|c| match c.link {
        Link::In(value) => Some(value),
        _ => None,
    }));
    let mut seen = vec![false; md.values.len()];
    // The bits that are read and not followed yet. A port that is no input is read from outside.
    let outside = md.ports.iter().filter(|p| p.direction != Direction::Input);
    let mut runs: Vec<(usize, Run)> = outside
        .map(|p| (p.signal.index(), (0, md[p.signal].width().unwrap_or(0))))
        .collect();
    loop {
        while let Some((signal, (low, width))) = runs.pop() {
            for &at in latches.get(&signal).into_iter().flatten() {
                let node = &md.nodes[at];
                let overlaps = node.uses.writes.iter().any(|part| match &part.bits {
                    PartBits::Range(bits) => bits.start < low + width && low < bits.end,
                    PartBits::All | PartBits::Some => true,
                });
                if let NodeKind::Latch { enable, data } = node.kind
                    && overlaps
                    && !std::mem::replace(&mut read[at], true)
                {
                    todo.extend([enable, data]);
                }
            }
        }
        let Some(value) = todo.pop() else {
            return read;
        };
        if std::mem::replace(&mut seen[value.index()], true) {
            continue;
        }
        match &md[value].op {
            Op::Read { signal, low } => runs.push((signal.index(), (*low, md[value].width))),
            op => slices::operands(op, |of| todo.push(of)),
        }
    }
}

impl Body<'_, '_> {
    fn op(&mut self, spec: OpSpec<'_>, source: Source) -> Made<OpId> {
        let (file, start, end) = self.build.read.at(source.file, source.span);
        let span = SrcSpan { file, start, end };
        let op = self.build.ir.add_op(self.m, spec, None, Some(span));
        op.map_err(Failure::Word)
    }

    fn value(&mut self, spec: OpSpec<'_>, source: Source) -> Made<ValueId> {
        let op = self.op(spec, source)?;
        Ok(ValueId::new(self.build.ir.op_results(op).start))
    }

    /// The value that constant operands make of an op, by the rules that the lowering of the
    /// exchange uses too. A parameter that selects an arm so leaves the other out, whose reads
    /// could close a cycle that the design does not have.
    fn decided(
        &mut self,
        kind: OpKind,
        attr: [u32; 2],
        width: u32,
        args: &[ValueId],
        source: Source,
    ) -> Made<Option<ValueId>> {
        let ir = &self.build.ir;
        let constants: Vec<Option<Bits>> = args
            .iter()
            .map(|a| ir.value_op(*a))
            .map(|op| (ir.op_kind(op) == OpKind::Const).then(|| ir.const_bits(op)))
            .collect();
        if constants.iter().all(Option::is_none) {
            return Ok(None);
        }
        let operands: Vec<Operand<'_>> = constants
            .iter()
            .map(|c| c.as_ref().map_or(Operand::Opaque, Operand::Const))
            .collect();
        match decide(kind, attr, width, &operands) {
            None => Ok(None),
            Some((_, Decided::Arg(at))) => Ok(args.get(at).copied()),
            Some((_, Decided::Const(bits))) => self.value(OpSpec::Const(&bits), source).map(Some),
        }
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId], source: Source) -> Made<ValueId> {
        let ir = &self.build.ir;
        let widths = args.iter().map(|a| ir.value_width(*a));
        let width = match kind {
            OpKind::XorR => 1,
            OpKind::Concat => widths.fold(0, u32::saturating_add),
            _ => widths.max().unwrap_or(0),
        };
        match self.decided(kind, [0, 0], width, args, source)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Nary { kind, args }, source),
        }
    }

    fn mux(&mut self, args: [ValueId; 3], source: Source) -> Made<ValueId> {
        let [sel, t, f] = args;
        let width = self.build.ir.value_width(t);
        match self.decided(OpKind::Mux, [0, 0], width, &args, source)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Mux { sel, t, f }, source),
        }
    }

    /// The select of a `onehot_mux` with an entry for each of `hits`, the first at bit 0, and a
    /// last one for the paths where none is 1; `None` unless no two of them are ever 1 together.
    /// The constants that they test show it, or the source says it with `unique` or `unique0`:
    /// where that is wrong, the `onehot_mux` is undefined, as in the lowering of the exchange. It
    /// is made once for all the variables of a `case`.
    fn exclusive(
        &mut self,
        hits: &[ValueId],
        unique: bool,
        source: Source,
    ) -> Made<Option<ValueId>> {
        if hits.len() < 2 {
            return Ok(None);
        }
        let key = (hits.to_vec(), unique);
        if let Some(made) = self.selects.get(&key) {
            return Ok(*made);
        }
        let (none, mut made) = if let Some((of, value)) = left(&self.build.ir, hits) {
            let value = self.constant(value.width(), |at| value.bit(at), source)?;
            let none = self.binary(Binary::Eq, [of, value], source)?;
            (none, vec![value, none])
        } else {
            let any = self.nary(OpKind::Or, hits, source)?;
            let none = self.nary(OpKind::Not, &[any], source)?;
            (none, vec![any, none])
        };
        let mut parts = vec![none];
        parts.extend(hits.iter().rev());
        let sel = self.concat(&parts, source)?;
        let proved = || {
            let decoded = select_decode_under(&self.build.ir, sel, &[]);
            decoded.exclusive && decoded.total
        };
        let sel = if unique || proved() {
            Some(sel)
        } else {
            made.push(sel);
            made.retain(|v| !hits.contains(v));
            let made = made.into_iter().map(|v| self.build.ir.value_op(v));
            self.build.unread.extend(made);
            None
        };
        self.selects.insert(key, sel);
        Ok(sel)
    }

    fn constant(&mut self, count: u32, bit: impl Fn(u32) -> bool, source: Source) -> Made<ValueId> {
        let bits = Bits::from_words(count, &words(count, bit)).map_err(Failure::Word)?;
        self.value(OpSpec::Const(&bits), source)
    }

    /// The values side by side, the most significant first.
    fn concat(&mut self, args: &[ValueId], source: Source) -> Made<ValueId> {
        match args {
            [one] => Ok(*one),
            _ => self.nary(OpKind::Concat, args, source),
        }
    }

    fn extract(&mut self, a: ValueId, (low, count): Run, source: Source) -> Made<ValueId> {
        if low == 0 && count == u64::from(self.build.ir.value_width(a)) {
            return Ok(a);
        }
        let (low, width) = (width(low), width(count));
        match self.decided(OpKind::Extract, [low, 0], width, &[a], source)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Extract { a, low, width }, source),
        }
    }

    fn zext(&mut self, a: ValueId, width: u32, source: Source) -> Made<ValueId> {
        self.extend(OpKind::Zext, a, width, source)
    }

    /// `kind` is a `zext` or a `sext`.
    fn extend(&mut self, kind: OpKind, a: ValueId, width: u32, source: Source) -> Made<ValueId> {
        if self.build.ir.value_width(a) == width {
            return Ok(a);
        }
        match self.decided(kind, [0, 0], width, &[a], source)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Ext { kind, a, width }, source),
        }
    }

    /// Where a signal is declared.
    fn declared(&self, signal: SignalId) -> Source {
        let declared = self.md[signal].declared;
        let design = self.build.read.elaboration.design();
        Source {
            frame: self.md.frame,
            file: declared.file,
            span: design.symbol(declared).name.span,
        }
    }

    fn find(&mut self, severity: Severity, code: &'static str, source: Source, message: String) {
        self.build.findings.push(Finding {
            place: self.build.read.place(source.file, source.span),
            severity,
            code,
            message,
        });
    }

    /// The ports of one direction, a leaf each.
    fn leaves(&self, direction: Direction) -> Vec<(SignalId, Leaf)> {
        let ports = self.md.ports.iter();
        let ports = ports.filter(|p| p.direction == direction && !self.wires.has_port(p.signal));
        ports
            .flat_map(|port| {
                let leaves = names::leaves(&self.md[port.signal].ty).unwrap_or_default();
                leaves.into_iter().map(|leaf| (port.signal, leaf))
            })
            .collect()
    }

    /// Marks a port of one bit that is declared with a range.
    fn mark(&mut self, op: OpId, signal: SignalId, leaf: &Leaf) -> Made<()> {
        let is_vector = leaf.width == 1 && names::ranged(&self.md[signal].ty);
        if is_vector {
            let marked = self.build.ir.set_port_vector(op);
            marked.map_err(Failure::Word)?;
        }
        Ok(())
    }

    fn port(&self, signal: SignalId, leaf: &Leaf) -> PortLeaf {
        PortLeaf {
            port: self.md[signal].name.clone(),
            low: leaf.low,
            width: width(leaf.width),
        }
    }

    fn inputs(&mut self) -> Made<Vec<PortLeaf>> {
        let mut out = Vec::new();
        for (signal, leaf) in self.leaves(Direction::Input) {
            let port = self.port(signal, &leaf);
            let name = format!("{}{}", names::path(&port.port), leaf.suffix);
            let width = port.width;
            let op = self.op(OpSpec::Input { name: &name, width }, self.declared(signal))?;
            self.mark(op, signal, &leaf)?;
            let value = ValueId::new(self.build.ir.op_results(op).start);
            self.pieces[signal.index()].push(Piece {
                low: leaf.low,
                end: leaf.low + leaf.width,
                value: Some(value),
            });
            out.push(port);
        }
        Ok(out)
    }

    fn outputs(&mut self) -> Made<Vec<PortLeaf>> {
        let mut out = Vec::new();
        for (signal, leaf) in self.leaves(Direction::Output) {
            let port = self.port(signal, &leaf);
            let name = format!("{}{}", names::path(&port.port), leaf.suffix);
            let source = self.declared(signal);
            let value = self.read(signal, (leaf.low, leaf.width), source)?;
            let op = self.op(OpSpec::Output { name: &name, value }, source)?;
            self.mark(op, signal, &leaf)?;
            out.push(port);
        }
        Ok(out)
    }

    /// The bits of a part of a signal. The survey has refused a part of unknown bits.
    fn part(&self, part: &Part) -> Run {
        match &part.bits {
            PartBits::Range(range) => (range.start, range.end - range.start),
            PartBits::All | PartBits::Some => (0, self.md[part.signal].width().unwrap_or(0)),
        }
    }

    /// A placeholder that drives a run of a signal.
    fn hold(&mut self, signal: SignalId, (low, count): Run, source: Source) -> Made<ValueId> {
        let width = width(count);
        let op = self.op(OpSpec::Undef { width }, source)?;
        let value = ValueId::new(self.build.ir.op_results(op).start);
        self.build.unread.push(op);
        self.pieces[signal.index()].push(Piece {
            low,
            end: low + count,
            value: Some(value),
        });
        Ok(value)
    }

    /// The placeholders of the nodes: an assignment is cut where the reads of its signal begin
    /// and end, from the lowest bit up; a register or a latch is one piece. An assignment of a
    /// signal that is `held` closes no cycle, so it is one piece too: another name of a register
    /// is then its output, not its parts side by side, and a register that keeps its value by
    /// that name shows it.
    fn hold_nodes(&mut self, cuts: &[BTreeSet<u64>], read_latches: &[bool]) -> Made<Vec<Holes>> {
        let held = held(self.md);
        let mut out = Vec::with_capacity(self.md.nodes.len());
        for (at, (node, is_read)) in self.md.nodes.iter().zip(read_latches).enumerate() {
            let mut holes = Vec::new();
            let is_temporary = matches!(node.kind, NodeKind::Latch { .. }) && !is_read;
            if is_temporary || self.wires.has_node(at) {
                out.push(holes);
                continue;
            }
            if matches!(node.kind, NodeKind::Simulation | NodeKind::Opaque(_)) {
                for part in &node.uses.writes {
                    let name = &self.md[part.signal].name;
                    let message = match node.what {
                        What::Initial => format!(
                            "the initial value of `{name}` has no effect on the bits that are written"
                        ),
                        What::Assign => {
                            format!("an assignment repeats the constant that drives `{name}`")
                        }
                        _ => format!("what only a simulation runs writes `{name}`"),
                    };
                    self.find(Severity::Note, IGNORED, node.source, message);
                }
            } else if let [part] = &node.uses.writes[..] {
                let (low, count) = self.part(part);
                let mut at = low;
                let inner = match node.kind {
                    NodeKind::Assign(value) => match self.md[value].op {
                        Op::Read { signal, .. } if held[signal.index()] => None,
                        _ => Some(&cuts[part.signal.index()]),
                    },
                    _ => None,
                };
                let inner = inner
                    .into_iter()
                    .flat_map(|cuts| cuts.range(low + 1..low + count));
                for end in inner.copied().chain([low + count]) {
                    let hole = self.hold(part.signal, (at, end - at), node.source)?;
                    holes.push((end - at, hole));
                    at = end;
                }
            }
            out.push(holes);
        }
        Ok(out)
    }

    /// The placeholders of what the instances drive: per connection, each part of an output, the
    /// most significant first.
    fn hold_instances(&mut self) -> Made<Vec<Vec<Holes>>> {
        let mut out = Vec::with_capacity(self.md.instances.len());
        for (i, instance) in self.md.instances.iter().enumerate() {
            let mut connections = Vec::with_capacity(instance.connections.len());
            for (c, connection) in instance.connections.iter().enumerate() {
                let mut holes = Vec::new();
                if let Link::Out(parts) = &connection.link
                    && !self.wires.has_connection(i, c)
                {
                    for part in parts {
                        let run = self.part(part);
                        holes.push((run.1, self.hold(part.signal, run, instance.source)?));
                    }
                }
                connections.push(holes);
            }
            out.push(connections);
        }
        Ok(out)
    }

    /// Sorts the pieces of each signal and closes the gaps. A bit with two drivers is refused:
    /// the Word IR has no resolution of a net.
    fn close_signals(&mut self) -> Made<()> {
        let mut unsupported = Vec::new();
        for (at, signal) in self.md.signals.iter().enumerate() {
            let mut pieces = std::mem::take(&mut self.pieces[at]);
            pieces.sort_by_key(|p| p.low);
            let mut closed = Vec::with_capacity(pieces.len());
            let mut end = 0;
            let last = signal.width().unwrap_or(0);
            let stop = Piece {
                low: last,
                end: last,
                value: None,
            };
            for piece in pieces.into_iter().chain([stop]) {
                if piece.low < end {
                    let source = self.declared(SignalId::new(at));
                    unsupported.push(crate::Unsupported {
                        construct: format!("two drivers of bit {} of `{}`", piece.low, signal.name),
                        place: self.build.read.place(source.file, source.span),
                    });
                }
                if end < piece.low {
                    closed.push(Piece {
                        low: end,
                        end: piece.low,
                        value: None,
                    });
                }
                end = end.max(piece.end);
                if piece.low < piece.end {
                    closed.push(piece);
                }
            }
            self.pieces[at] = closed;
        }
        if unsupported.is_empty() {
            Ok(())
        } else {
            Err(Failure::Unsupported(unsupported))
        }
    }

    /// The value of a run of a signal.
    fn read(&mut self, signal: SignalId, (low, count): Run, source: Source) -> Made<ValueId> {
        let end = low + count;
        let first = self.pieces[signal.index()].partition_point(|p| p.end <= low);
        let mut parts = Vec::new();
        for at in first..self.pieces[signal.index()].len() {
            let piece = &self.pieces[signal.index()][at];
            if piece.low >= end {
                break;
            }
            let (from, to) = (piece.low, piece.end);
            let value = match piece.value {
                Some(value) => value,
                None => self.undriven(signal, at, source)?,
            };
            let run = (low.max(from) - from, end.min(to) - low.max(from));
            parts.push(self.extract(value, run, source)?);
        }
        parts.reverse();
        self.concat(&parts, source)
    }

    /// The value of a piece that nothing drives: any, and the same for each read.
    fn undriven(&mut self, signal: SignalId, at: usize, source: Source) -> Made<ValueId> {
        let piece = &self.pieces[signal.index()][at];
        let (low, end) = (piece.low, piece.end);
        let width = width(end - low);
        let value = self.value(OpSpec::Undef { width }, source)?;
        self.pieces[signal.index()][at].value = Some(value);
        let name = &self.md[signal].name;
        let message = format!("nothing drives the bits {low} to {} of `{name}`", end - 1);
        self.find(Severity::Warning, UNDRIVEN, source, message);
        Ok(value)
    }

    /// Makes every run of a value that a node or a connection needs.
    fn values(&mut self, nodes: &[Holes]) -> Made<()> {
        let md = self.md;
        let mut roots: Vec<(Value, Run)> = Vec::new();
        let all = |value: Value| (value, (0, md[value].width));
        for (node, holes) in md.nodes.iter().zip(nodes) {
            match &node.kind {
                NodeKind::Assign(value) => {
                    let mut low = 0;
                    for (count, _) in holes {
                        roots.push((*value, (low, *count)));
                        low += count;
                    }
                }
                NodeKind::Reg {
                    clock,
                    enable,
                    data,
                    reset,
                    ..
                } => {
                    roots.extend([all(*clock), all(*data)]);
                    roots.extend(enable.map(all));
                    // The reset value is made with the register.
                    roots.extend(reset.map(|r| all(r.signal)));
                }
                // One that nothing reads has no placeholder.
                NodeKind::Latch { enable, data } if !holes.is_empty() => {
                    roots.extend([all(*enable), all(*data)]);
                }
                NodeKind::Latch { .. } | NodeKind::Opaque(_) | NodeKind::Simulation => {}
            }
        }
        for (i, instance) in md.instances.iter().enumerate() {
            for (c, connection) in instance.connections.iter().enumerate() {
                if let Link::In(value) = connection.link
                    && !self.wires.has_connection(i, c)
                {
                    roots.push(all(value));
                }
            }
        }
        let needed = Needed::new(md, roots);
        for at in 0..md.values.len() {
            let id = Value::new(at);
            for run in needed.of(at) {
                let value = if run == (0, md[id].width) {
                    self.whole(id)?
                } else {
                    self.run(id, run)?
                };
                self.made.insert((at, run), value);
            }
        }
        Ok(())
    }

    /// A run that is made already: a value comes after those it is made of.
    fn get(&self, value: Value, run: Run) -> Made<ValueId> {
        self.made
            .get(&(value.index(), run))
            .copied()
            .ok_or_else(|| {
                let name = self.build.ir.module_name(self.m);
                Failure::Word(Diagnostic::new(
                    craft_word::codes::WRD0103,
                    format!("a value of the module `{name}` is read before it is made"),
                ))
            })
    }

    fn all(&self, value: Value) -> Made<ValueId> {
        self.get(value, (0, self.md[value].width))
    }

    /// A part of a value.
    fn run(&mut self, id: Value, run: Run) -> Made<ValueId> {
        let value = &self.md[id];
        let source = value.source;
        if slices::form(&value.op) == Form::Part {
            let all = self.all(id)?;
            return self.extract(all, run, source);
        }
        let (low, count) = run;
        match &value.op {
            Op::Read { signal, low: at } => self.read(*signal, (at + low, count), source),
            Op::Extract { of, low: at } => self.get(*of, (at + low, count)),
            _ => self.apart(id, run),
        }
    }

    /// A run of an op that keeps the bits apart, or all of it.
    fn apart(&mut self, id: Value, run: Run) -> Made<ValueId> {
        let value = &self.md[id];
        let (source, (low, count)) = (value.source, run);
        match &value.op {
            Op::Constant(bits) => {
                let bit = |at: u32| {
                    let at = u32::try_from(low + u64::from(at));
                    at.is_ok_and(|at| bits.bit(at) == Bit::One)
                };
                self.constant(width(count), bit, source)
            }
            Op::Not(of) => {
                let of = self.get(*of, run)?;
                self.nary(OpKind::Not, &[of], source)
            }
            Op::Mux {
                arms,
                other,
                unique,
            } => {
                let mut hits = Vec::with_capacity(arms.len());
                let mut data = Vec::with_capacity(arms.len() + 1);
                for arm in arms {
                    hits.push(self.all(arm.select)?);
                    data.push(self.get(arm.then, run)?);
                }
                let other = self.get(*other, run)?;
                // Else the first that holds counts, which a chain says.
                if let Some(sel) = self.exclusive(&hits, *unique, source)? {
                    data.push(other);
                    return self.value(OpSpec::OnehotMux { sel, data: &data }, source);
                }
                let mut value = other;
                for (sel, then) in hits.into_iter().zip(data).rev() {
                    value = self.mux([sel, then, value], source)?;
                }
                Ok(value)
            }
            Op::Concat(parts) => {
                let mut args = Vec::new();
                for (part, run) in slices::under(self.md, parts, run) {
                    args.push(self.get(part, run)?);
                }
                args.reverse();
                self.concat(&args, source)
            }
            Op::Binary { op, lhs, rhs } => {
                let args = [self.get(*lhs, run)?, self.get(*rhs, run)?];
                self.binary(*op, args, source)
            }
            _ => {
                let width = width(count);
                self.value(OpSpec::Undef { width }, source)
            }
        }
    }

    fn whole(&mut self, id: Value) -> Made<ValueId> {
        let value = &self.md[id];
        let source = value.source;
        match &value.op {
            Op::Read { signal, low } => self.read(*signal, (*low, value.width), source),
            Op::Extract { of, low } => {
                let of = self.all(*of)?;
                self.extract(of, (*low, value.width), source)
            }
            Op::Concat(parts) => match extension(self.md, parts) {
                None => self.apart(id, (0, value.width)),
                Some((kind, above)) => {
                    let below: Vec<ValueId> = parts[above..]
                        .iter()
                        .map(|part| self.all(*part))
                        .collect::<Made<_>>()?;
                    let a = self.concat(&below, source)?;
                    self.extend(kind, a, width(value.width), source)
                }
            },
            Op::Parity(of) => {
                let of = self.all(*of)?;
                self.nary(OpKind::XorR, &[of], source)
            }
            Op::Binary { op, lhs, rhs } => {
                let args = [self.all(*lhs)?, self.all(*rhs)?];
                self.binary(*op, args, source)
            }
            Op::Pick { of, at, row } => {
                let (a, i) = (self.all(*of)?, self.all(*at)?);
                if let Some(rows) = rows(self.md, *of, *row).filter(|_| value.width == *row) {
                    let a = self.array(a, &rows, source)?;
                    return self.value(OpSpec::ArrayGet { a, i }, source);
                }
                let (start, width) = (self.place(i, *row, 0, source)?, width(value.width));
                self.value(OpSpec::Shiftx { a, start, width }, source)
            }
            Op::Put {
                of,
                at,
                row,
                low,
                with,
            } => {
                let (a, i, v) = (self.all(*of)?, self.all(*at)?, self.all(*with)?);
                let end = low + self.md[*with].width;
                if let Some(rows) = rows(self.md, *of, *row).filter(|_| end <= *row) {
                    let a = self.array(a, &rows, source)?;
                    let v = self.within([a, i, v], (*low, end), *row, source)?;
                    let a = self.value(OpSpec::ArrayInject { a, i, v }, source)?;
                    let to = Ty::Int(width(value.width));
                    return self.value(OpSpec::Bitcast { a, to }, source);
                }
                let at = self.place(i, *row, *low, source)?;
                self.put([a, at, v], source)
            }
            _ => self.apart(id, (0, value.width)),
        }
    }

    fn binary(&mut self, op: Binary, args: [ValueId; 2], source: Source) -> Made<ValueId> {
        let pred = match op {
            Binary::And => return self.nary(OpKind::And, &args, source),
            Binary::Or => return self.nary(OpKind::Or, &args, source),
            Binary::Xor => return self.nary(OpKind::Xor, &args, source),
            Binary::Add => return self.nary(OpKind::Add, &args, source),
            Binary::Sub => return self.nary(OpKind::Sub, &args, source),
            Binary::Mul => return self.nary(OpKind::Mul, &args, source),
            Binary::DivU => return self.nary(OpKind::DivU, &args, source),
            Binary::DivS => return self.nary(OpKind::DivS, &args, source),
            Binary::RemU => return self.nary(OpKind::ModU, &args, source),
            Binary::RemS => return self.nary(OpKind::ModS, &args, source),
            Binary::Shl => return self.nary(OpKind::Shl, &args, source),
            Binary::ShrU => return self.nary(OpKind::ShrU, &args, source),
            Binary::ShrS => return self.nary(OpKind::ShrS, &args, source),
            Binary::Eq => Pred::Eq,
            Binary::Ne => Pred::Ne,
            Binary::LtU => Pred::Ult,
            Binary::LtS => Pred::Slt,
            Binary::LeU => Pred::Ule,
            Binary::LeS => Pred::Sle,
        };
        let [a, b] = args;
        match self.decided(OpKind::Icmp, [u32::from(pred.code()), 0], 1, &args, source)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Icmp { pred, a, b }, source),
        }
    }

    fn array(&mut self, a: ValueId, rows: &Rows, source: Source) -> Made<ValueId> {
        let to = Ty::Array {
            len: rows.count,
            elem: rows.width,
        };
        self.value(OpSpec::Bitcast { a, to }, source)
    }

    /// The row `i` of the array `a` with `v` as its bits from `low` to `end`: `v` itself where it
    /// is the whole row.
    fn within(
        &mut self,
        [a, i, v]: [ValueId; 3],
        (low, end): (u64, u64),
        row: u64,
        source: Source,
    ) -> Made<ValueId> {
        if (low, end) == (0, row) {
            return Ok(v);
        }
        let old = self.value(OpSpec::ArrayGet { a, i }, source)?;
        let mut parts = Vec::new();
        if end < row {
            parts.push(self.extract(old, (end, row - end), source)?);
        }
        parts.push(v);
        if low > 0 {
            parts.push(self.extract(old, (0, low), source)?);
        }
        self.concat(&parts, source)
    }

    /// The bit `low` of the row `i`, as wide as it takes to keep the top bits of the product:
    /// the place is below `2^n * max(row, low)` for an `i` of `n` bits.
    fn place(&mut self, i: ValueId, row: u64, low: u64, source: Source) -> Made<ValueId> {
        if (row, low) == (1, 0) {
            return Ok(i);
        }
        let wide = self.build.ir.value_width(i) + row.max(low).ilog2() + 1;
        let number = |n: u64| move |bit: u32| n.checked_shr(bit).is_some_and(|n| n & 1 == 1);
        let i = self.zext(i, wide, source)?;
        let row = self.constant(wide, number(row), source)?;
        let at = self.nary(OpKind::Mul, &[i, row], source)?;
        if low == 0 {
            return Ok(at);
        }
        let low = self.constant(wide, number(low), source)?;
        self.nary(OpKind::Add, &[at, low], source)
    }

    /// `of` with the bits of `with` in place of its own from the bit `at` up: a mask of the width
    /// of `with` and `with` itself, shifted by `at`. What falls off the end is dropped.
    fn put(&mut self, [of, at, with]: [ValueId; 3], source: Source) -> Made<ValueId> {
        let ir = &self.build.ir;
        let (count, patch) = (ir.value_width(of), ir.value_width(with));
        let wide = count.max(patch).max(ir.value_width(at));
        let at = self.zext(at, wide, source)?;
        let ones = self.constant(wide, |bit| bit < patch, source)?;
        let mask = self.nary(OpKind::Shl, &[ones, at], source)?;
        let with = self.zext(with, wide, source)?;
        let with = self.nary(OpKind::Shl, &[with, at], source)?;
        let old = self.zext(of, wide, source)?;
        let keep = self.nary(OpKind::Not, &[mask], source)?;
        let old = self.nary(OpKind::And, &[old, keep], source)?;
        let all = self.nary(OpKind::Or, &[old, with], source)?;
        self.extract(all, (0, u64::from(count)), source)
    }

    /// A signal that is active at the level that `edge` leads to, as one that is active high.
    fn level(&mut self, signal: Value, edge: Edge, source: Source) -> Made<ValueId> {
        let signal = self.all(signal)?;
        match edge {
            Edge::Pos => Ok(signal),
            Edge::Neg => self.nary(OpKind::Not, &[signal], source),
        }
    }

    fn node(&mut self, node: &Node, holes: &Holes) -> Made<()> {
        let source = node.source;
        if let NodeKind::Assign(value) = node.kind {
            let mut low = 0;
            for (count, hole) in holes {
                let made = self.get(value, (low, *count))?;
                self.drivers.insert(*hole, made);
                low += count;
            }
            return Ok(());
        }
        let ([(count, hole)], [part]) = (&holes[..], &node.uses.writes[..]) else {
            return Ok(());
        };
        let signal = &self.md[part.signal];
        let (low, _) = self.part(part);
        let name = names::of_bits(&signal.name, &signal.ty, low, low + count).unwrap_or_default();
        let made = match &node.kind {
            NodeKind::Reg {
                clock,
                edge,
                enable,
                data,
                reset,
            } => {
                let clk = self.level(*clock, *edge, source)?;
                let en = enable.map(|e| self.all(e)).transpose()?;
                let d = self.all(*data)?;
                let reset = match reset {
                    None => None,
                    Some(r) => Some(Reset {
                        kind: ResetKind::Async,
                        signal: self.level(r.signal, r.edge, source)?,
                        value: self.reset_value(r.value, &signal.name)?,
                    }),
                };
                let name = &name;
                self.value(
                    OpSpec::Reg {
                        name,
                        clk,
                        d,
                        en,
                        reset,
                    },
                    source,
                )?
            }
            NodeKind::Latch { enable, data } => {
                let (en, d) = (self.all(*enable)?, self.all(*data)?);
                self.value(OpSpec::Latch { name: &name, en, d }, source)?
            }
            _ => return Ok(()),
        };
        self.drivers.insert(*hole, made);
        Ok(())
    }

    /// The reset value of a register, one constant. The survey has refused any other. The Word IR
    /// has no undefined bit in it: such a bit is reset to 0, with a note.
    fn reset_value(&mut self, value: Value, name: &str) -> Made<ValueId> {
        let source = self.md[value].source;
        let bits = constant(self.md, value).unwrap_or_default();
        if bits.iter().any(Option::is_none) {
            let message = format!("undefined bits of the reset value of `{name}` are 0");
            self.find(Severity::Note, IGNORED, source, message);
        }
        let bit = |at: u32| bits.get(at as usize).copied().flatten() == Some(true);
        self.constant(width(self.md[value].width), bit, source)
    }

    /// An instance, or each element of an array of them. What an array is given or drives is
    /// that of its elements side by side, the last one's in the lowest bits.
    fn instance(&mut self, at: usize, holes: &[Holes]) -> Made<()> {
        let instance = &self.md.instances[at];
        let Of::Module(of) = &instance.of else {
            return Ok(());
        };
        self.defaults(instance);
        let elements = elements(instance);
        let mut results = Vec::with_capacity(elements.len());
        for (place, suffix) in elements.iter().enumerate() {
            // How many elements have their bits below those of this one.
            let below = elements.len() - 1 - place;
            let mut args = Vec::new();
            for port in 0..self.build.interfaces[of].inputs.len() {
                args.push(self.argument(at, *of, port, below, elements.len())?);
            }
            let name = format!("{}{suffix}", names::path(&instance.name));
            let spec = OpSpec::Inst {
                callee: self.build.interfaces[of].module,
                name: &name,
                args: &args,
            };
            let op = self.op(spec, instance.source)?;
            self.instances.push(Some(op));
            results.push(self.build.ir.op_results(op));
        }
        for (connection, holes) in instance.connections.iter().zip(holes) {
            if holes.is_empty() {
                continue;
            }
            // The leaves of the port, the most significant first, of one element after another.
            let outputs = &self.build.interfaces[of].outputs;
            let mut leaves: Vec<(u64, usize)> = outputs
                .iter()
                .enumerate()
                .filter(|(_, leaf)| leaf.port == connection.port)
                .map(|(at, leaf)| (leaf.low, at))
                .collect();
            leaves.sort_unstable();
            let mut whole = Vec::new();
            for result in &results {
                let of_element = leaves
                    .iter()
                    .rev()
                    .filter_map(|(_, at)| result.clone().nth(*at));
                whole.extend(of_element.map(ValueId::new));
            }
            self.connect(connection, &whole, holes, instance.source)?;
        }
        Ok(())
    }

    /// Says which inputs of an instance nothing is connected to and read the default value of
    /// their type. One that declares a value of its own reads that, as its header says.
    fn defaults(&mut self, instance: &Instance) {
        let elaboration = &self.build.read.elaboration;
        let open = elaboration.unconnected(instance.symbol).unwrap_or_default();
        for (port, _) in open {
            let port = elaboration.design().symbol(port);
            if !matches!(&port.kind, SymbolKind::Port(port) if port.default.is_none()) {
                continue;
            }
            let name = &port.name.text;
            let mut connections = instance.connections.iter();
            let Some(value) = connections.find_map(|c| match c.link {
                Link::In(value) if *c.port == **name => Some(value),
                _ => None,
            }) else {
                continue;
            };
            let of = &instance.name;
            if constant(self.md, value).is_some_and(|bits| bits.contains(&None)) {
                let message =
                    format!("nothing drives the four-state bits of the port `{name}` of `{of}`");
                self.find(Severity::Warning, UNDRIVEN, instance.source, message);
            }
            let message = format!(
                "nothing drives the port `{name}` of `{of}`; it reads the default value of its type"
            );
            self.find(Severity::Note, DEFAULT, instance.source, message);
        }
    }

    /// The operand for the input `port` of an element of an instance of `of`.
    fn argument(
        &mut self,
        at: usize,
        of: astli_ir::ModuleId,
        port: usize,
        below: usize,
        count: usize,
    ) -> Made<ValueId> {
        let leaf = &self.build.interfaces[&of].inputs[port];
        let (low, width) = (leaf.low, leaf.width);
        let instance = &self.md.instances[at];
        let mut connections = instance.connections.iter();
        let place = connections.position(|c| c.port == leaf.port);
        if place.is_some_and(|place| self.wires.has_connection(at, place)) {
            // A load: its bits are those of the wire.
            return self.value(OpSpec::Undef { width }, instance.source);
        }
        let given = instance.connections.iter().find_map(|c| match c.link {
            Link::In(value) if c.port == leaf.port => Some(value),
            _ => None,
        });
        if let Some(value) = given {
            let each = self.md[value].width / count as u64;
            let run = (below as u64 * each + low, u64::from(width));
            let value = self.all(value)?;
            return self.extract(value, run, instance.source);
        }
        let message = format!(
            "nothing drives the port `{}` of `{}`",
            leaf.port, instance.name
        );
        self.find(Severity::Warning, UNDRIVEN, instance.source, message);
        self.value(OpSpec::Undef { width }, instance.source)
    }

    /// Gives the outputs `whole` of an instance, the most significant first, to the parts that
    /// they drive.
    fn connect(
        &mut self,
        connection: &Connection,
        whole: &[ValueId],
        holes: &Holes,
        source: Source,
    ) -> Made<()> {
        let total: u64 = holes.iter().map(|(count, _)| count).sum();
        let ir = &self.build.ir;
        let given: u64 = whole.iter().map(|v| u64::from(ir.value_width(*v))).sum();
        if total != given {
            return Err(Failure::Unsupported(vec![crate::Unsupported {
                construct: format!(
                    "the port `{}` of {given} bits, which drives {total}",
                    connection.port
                ),
                place: self.build.read.place(source.file, source.span),
            }]));
        }
        let whole = self.concat(whole, source)?;
        let mut low = total;
        for (count, hole) in holes {
            low -= count;
            let made = self.extract(whole, (low, *count), source)?;
            self.drivers.insert(*hole, made);
        }
        Ok(())
    }

    /// Hands the value of each placeholder to the build, through the placeholders that drive
    /// one another.
    fn settle(&mut self) -> Made<()> {
        for hole in self.drivers.keys() {
            let mut value = self.drivers[hole];
            let mut steps = 0;
            while let Some(next) = self.drivers.get(&value) {
                value = *next;
                steps += 1;
                if steps > self.drivers.len() {
                    let name = self.build.ir.module_name(self.m);
                    return Err(Failure::Word(Diagnostic::new(
                        craft_word::codes::WRD0104,
                        format!("a signal of the module `{name}` drives itself"),
                    )));
                }
            }
            self.build.replaced.insert(*hole, value);
        }
        Ok(())
    }
}

/// The suffix of the name of each element of an array of instances, the first element first;
/// one empty suffix for an instance that is no array.
fn elements(instance: &Instance) -> Vec<String> {
    let mut out = vec![String::new()];
    for (left, right) in instance.dims.iter().flatten() {
        let step = if left <= right { 1 } else { -1 };
        let count = left.abs_diff(*right);
        let indexes = std::iter::successors(Some(*left), move |i| i.checked_add(step));
        let indexes: Vec<i64> = indexes.zip(0..=count).map(|(i, _)| i).collect();
        out = out
            .iter()
            .flat_map(|e| indexes.iter().map(move |i| format!("{e}[{i}]")))
            .collect();
    }
    out
}
