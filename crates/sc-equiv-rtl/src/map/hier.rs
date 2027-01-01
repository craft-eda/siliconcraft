//! Hierarchy: bodies, ports, continuous assignments, instances and local references.
//!
//! `map_design` maps the design below one top instance into a [`Model`]. The rules follow
//! IEEE 1800-2023 clause 23 (modules and hierarchy), 27 (generate constructs) and 10.3
//! (continuous assignments).
//!
//! - One model module for each distinct elaborated body (23.3, 23.10). slang writes the body of
//!   instances with equal parameters once and links the others to it, so the module is found by
//!   the node of the body; a different parameter value is a different body and a different
//!   module. The module is named by its definition.
//! - A port is the declared name of its symbol (`DeclName`: the identifier and the declared
//!   range of each packed dimension, 7.4.1) and the signal of its internal net or variable. Value
//!   bit 0 is the last declared position, the least significant bit; an ascending range
//!   `[0:3]` has the bit with index 3 at value bit 0. A signal inside a generate block is named
//!   by the path of the blocks (`g[2].w`, 27.4). A struct signal is named as one vector;
//!   [`ExprCtx::reg_name`] gives the names of its members. An input or output port whose type
//!   holds an unpacked struct is one port for each leaf of the type ([`array::struct_leaves`]:
//!   `s.x`, `s.a[0].y`, the synthesis names), handled as the element ports of an array port.
//! - Each variable or net has one signal, read by every expression. Its drivers are pieces of bits
//!   (continuous assignments, net declaration assignments, the output connections of instances);
//!   when the last driver of a symbol is mapped the pieces are joined by one concatenation node
//!   whose result is the signal. A bit with two drivers is `EQV0112` (6.5, 10.3.2); a bit nobody
//!   drives is x for a four-state variable, 0 for a two-state one (Table 6-7, p. 107; defined),
//!   and for a net an `Op::Undriven` (value x, drive 0), so the comparison sees the missing
//!   drive (6.6.1); a z that reaches logic is refused by the model.
//! - A reference by hierarchical name (`g[2].w`, `blk.t`, 23.6) into a generate or block scope
//!   of the same body is the signal of the symbol it names. A name that leads out of the body
//!   (into another instance or to an enclosing scope) is `EQV0113`. References inside the
//!   constructs that are ignored are never mapped, so they are never refused.
//! - Every signal is "maybe x" unless it is proved otherwise (see `ExprCtx::mark_defined`). An
//!   input port is defined if its instances connect it, all of them, from a defined signal (the
//!   top: always). A symbol is defined if all its bits are driven by defined pieces. The bodies are
//!   mapped parents first, and the procedural blocks, assignments and instances of one body in
//!   the order of their dependencies (a driver before the items that read its symbol; a cycle
//!   falls back to the source order), so the definedness of a wire does not depend on where it
//!   is written. A symbol is joined, and so can be defined, only after every item that may write
//!   it; an item mapped before that reads it as maybe x.
//! - A module the compilation does not define is a library cell ([`cells`]);
//!   procedural blocks, subroutines, interfaces, initial values and tri-state drivers belong to
//!   their own modules, which are called from here and refuse until they exist.
//!
//! Costs, for `n` nodes of the AST: the bodies are found once each (`O(distinct bodies)` map
//! operations, the work of a body is `O(its nodes)`), a model module is built once for all its
//! instances, an instance costs its connections (`O(ports)`), a driver piece costs `O(log
//! pieces)` for the overlap check, and the join of a symbol is `O(pieces)`. The ordering of the
//! items of a body is `O(items + reads)` with a heap. The recursion depth is the depth of the
//! hierarchy plus the nesting of generate blocks, capped at [`MAX_HIERARCHY_DEPTH`] and
//! [`MAX_GENERATE_DEPTH`] (`EQV0146`); the walk over the reads of an expression is iterative.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{Binder, CellLib};
use sc_equiv_model::facts::Facts;
use sc_equiv_model::ir::{
    Bit4, Bits4, Conn, DeclName, Dir, Inst, InstTarget, Model, Module, ModuleId, Node as ModelNode,
    Op, Port, Selector, SigId,
};
use sc_equiv_model::rules::Rules;

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::{
    EQV0101, EQV0104, EQV0112, EQV0133, EQV0139, EQV0141, EQV0142, EQV0143, EQV0144, EQV0145,
    EQV0146, EQV0149, EQV0160, EQV0161, EQV0162, EQV0163, EQV0165, EQV0184, EQV0190, EQV0191,
    EQV0192, EQV0193,
};
use crate::iface_refs::is_interface;
use crate::map::expr::{ExprCtx, LvPart, map_expr, name_piece};
use crate::map::stream::{self, Wiring};
use crate::map::{
    MapOptions, array, cells, iface, init, proc_comb, proc_ff, proc_loop, reset, subprog, tristate,
};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "a port: its name, direction and the signal of its internal symbol, 23.2"; "Port");
    Supported("SymbolKind", "a net of type wire, with the assignment of its declaration, 6.5, 10.3.1"; "Net");
    Supported("SymbolKind", "a variable; an initial value is the initial value rules"; "Variable");
    Supported("SymbolKind", "the built-in net type wire"; "NetType");
    Supported("SymbolKind", "a continuous assignment, 10.3"; "ContinuousAssign");
    Supported("SymbolKind", "a loop generate construct, 27.4: one block for each iteration"; "GenerateBlockArray");
    Supported("SymbolKind", "a generate block; a block that is not instantiated is skipped, 27.3"; "GenerateBlock");
    Ignored("SymbolKind", "the loop variable of a generate loop; its value is the parameter of each block"; "Genvar");
    Ignored("SymbolKind", "the enum values a type declaration of a body brings into the scope; they carry no hardware, their values are read through the type, 6.19"; "TransparentMember");
    Ignored("SymbolKind", "an empty member, a lone `;` in a body or a block; it carries no hardware"; "EmptyMember");
    Ignored("SymbolKind", "an attribute instance, 5.12: it has no effect on the semantics unless a tool defines one, and none is defined"; "Attribute");
    Ignored("SymbolKind", "a package, a scope and not logic, 26.2: its parameters, types and subroutines are read where a body uses them"; "Package");
    Ignored("SymbolKind", "the void type, 6.13: it has no value, a call of a void subroutine is a statement, 13.4.1"; "VoidType");
    Ignored("SymbolKind", "a package import: slang has resolved every name it makes visible, 26.3"; "WildcardImport", "ExplicitImport");
    Supported("ExpressionKind", "the assignment of a continuous assignment or an output connection"; "Assignment");
    Supported("ExpressionKind", "the value of the port in an output connection"; "EmptyArgument");
    Supported("ExpressionKind", "a reference to a signal of a generate or block scope of the same body, 23.6, or to a member of an interface port or instance, 25.5"; "HierarchicalValue");
    Supported("ArgumentDirection", "an input port"; "In");
    Supported("ArgumentDirection", "an output port"; "Out");
};

/// The deepest hierarchy the mapping follows (the pinned slang limits it to 128).
pub const MAX_HIERARCHY_DEPTH: u32 = 256;

/// The deepest nesting of generate blocks inside one body the mapping follows.
pub const MAX_GENERATE_DEPTH: u32 = 256;

type R<T> = Result<T, Vec<Diagnostic>>;

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

fn at(files: &[String], n: &Node) -> String {
    let p = crate::ast::place(files, n);
    if p.is_empty() {
        p
    } else {
        format!(" (at {p})")
    }
}

fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0104,
        format!(
            "node `{}::{}` `{}` lacks the member `{key}` in the form the serializer writes",
            n.context, n.kind, n.name
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn invariant(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(
        Diagnostic::new(EQV0139, format!("node `{}::{}`: {why}", n.context, n.kind))
            .with_payload(crate::ast::at_payload(n)),
    )
}

/// A state the mapping should have made impossible (`EQV0143`).
fn internal(why: String) -> Vec<Diagnostic> {
    one(Diagnostic::new(EQV0143, why))
}

fn unsupported(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping: {why}",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

/// The refusal of a mapping module that is not written yet: `EQV0101`.
#[must_use]
pub fn not_mapped(n: &Node, what: &str) -> Vec<Diagnostic> {
    unsupported(n, &format!("{what} is not mapped yet"))
}

/// The members of a scope (a body, a generate block or a generate array), each with its id.
fn members<'a>(ast: &'a Ast, scope: &Node) -> R<Vec<(NodeId, &'a Node)>> {
    match scope.get("members") {
        None => Ok(Vec::new()),
        Some(Value::List(items)) => items
            .iter()
            .map(|v| match v {
                Value::Node(id) => ast.node(*id).map(|n| (*id, n)).map_err(one),
                _ => Err(malformed(scope, "members")),
            })
            .collect(),
        Some(_) => Err(malformed(scope, "members")),
    }
}

/// The node of the body of an instance, whether slang wrote it there or linked to the one it
/// wrote for an instance with the same parameters.
fn body_of(ast: &Ast, inst: &Node) -> R<NodeId> {
    match inst.get("body") {
        Some(Value::Node(id)) => Ok(*id),
        Some(Value::Link(l)) => ast.target(l).map_err(one),
        _ => Err(malformed(inst, "body")),
    }
}

/// The node a link member names.
fn link_of(ast: &Ast, n: &Node, key: &str) -> R<NodeId> {
    match n.get(key) {
        Some(Value::Link(l)) => ast.target(l).map_err(one),
        _ => Err(malformed(n, key)),
    }
}

/// The symbols that the expression below `root` reads (by a `symbol` link), added to `out`. A
/// subtree of a refused kind is skipped: the mapping reports it when it reaches it. The walk
/// keeps its own stack of nodes and of values, so neither the depth of the expression nor the
/// nesting of lists inside a node uses the call stack.
pub(crate) fn reads_of(ast: &Ast, root: &Node, out: &mut BTreeSet<NodeId>) {
    let mut nodes = vec![root];
    while let Some(n) = nodes.pop() {
        if crate::map::expr::is_type_query(n) {
            continue;
        }
        let mut values: Vec<(&str, &Value)> = n
            .fields
            .iter()
            .filter(|(k, _)| k != "type")
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        while let Some((key, v)) = values.pop() {
            match v {
                Value::Node(id) => {
                    if let Ok(c) = ast.node(*id) {
                        nodes.push(c);
                    }
                }
                Value::List(items) => values.extend(items.iter().map(|i| (key, i))),
                Value::Obj(items) => values.extend(items.iter().map(|(k, i)| (k.as_str(), i))),
                Value::Link(l)
                    if key == "symbol"
                        && matches!(n.kind.as_str(), "NamedValue" | "HierarchicalValue") =>
                {
                    if let Ok(t) = ast.target(l) {
                        out.insert(t);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The symbols that the procedural code below `root` may write, added to `out`: the base symbol
/// of the left side of every assignment (the output arguments of a call are assignments too),
/// of the operand of every `++` and `--`, and the variable of every declaration. A left side of another form adds every symbol it
/// names, so the set never misses a symbol the mapping drives. A call writes what the body of the
/// subroutine writes, its own variables included, and each body is read once. Iterative, each
/// node is visited once and each left side once more.
pub(crate) fn writes_of(ast: &Ast, root: &Node, out: &mut BTreeSet<NodeId>) {
    let mut nodes = vec![root];
    let mut called = BTreeSet::new();
    while let Some(n) = nodes.pop() {
        if n.kind == "Call"
            && let Ok(Some(c)) = subprog::callee(ast, n)
            && called.insert(c.id)
        {
            nodes.push(c.body);
        }
        let target = match n.kind.as_str() {
            "Assignment" => ast.child(n, "left").ok().flatten(),
            "UnaryOp" if proc_loop::is_incdec(n) => ast.child(n, "operand").ok().flatten(),
            _ => None,
        };
        if let Some(t) = target {
            lvalue_bases(ast, t, out);
        }
        // A declaration in the block writes its variable with its initial value (a `for`
        // header variable, an automatic variable).
        if n.kind == "VariableDeclaration"
            && let Some(Value::Link(l)) = n.get("symbol")
            && let Ok(t) = ast.target(l)
        {
            out.insert(t);
        }
        let mut values: Vec<&Value> = n
            .fields
            .iter()
            .filter(|(k, _)| k != "type")
            .map(|(_, v)| v)
            .collect();
        while let Some(v) = values.pop() {
            match v {
                Value::Node(id) => {
                    if let Ok(c) = ast.node(*id) {
                        nodes.push(c);
                    }
                }
                Value::List(items) => values.extend(items.iter()),
                Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                _ => {}
            }
        }
    }
}

/// The symbols an lvalue writes: the base of each select and member access, each operand of a
/// concatenation or streaming concatenation; any other form adds every symbol it reads.
fn lvalue_bases(ast: &Ast, left: &Node, out: &mut BTreeSet<NodeId>) {
    let mut stack = vec![left];
    while let Some(n) = stack.pop() {
        match n.kind.as_str() {
            "ElementSelect" | "RangeSelect" | "MemberAccess" => match ast.child(n, "value") {
                Ok(Some(v)) => stack.push(v),
                _ => reads_of(ast, n, out),
            },
            "Concatenation" | "Streaming" => {
                let operands = stream::target_operands(n);
                if operands.is_empty() {
                    reads_of(ast, n, out);
                }
                for v in operands {
                    match v {
                        Value::Node(id) => {
                            if let Ok(c) = ast.node(*id) {
                                stack.push(c);
                            }
                        }
                        _ => reads_of(ast, n, out),
                    }
                }
            }
            "NamedValue" | "HierarchicalValue" => match n.get("symbol") {
                Some(Value::Link(l)) => {
                    if let Ok(t) = ast.target(l) {
                        out.insert(t);
                    }
                }
                _ => reads_of(ast, n, out),
            },
            _ => reads_of(ast, n, out),
        }
    }
}

// ---- the body under construction ----

/// A piece of the bits of a symbol with one driver.
#[derive(Clone, Copy, Debug)]
struct Piece {
    width: u32,
    sig: SigId,
    defined: bool,
    /// The continuous assignment that drives it, an index into `BodyMap::conts`.
    cont: Option<u32>,
}

/// A variable or net of the body.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four independent facts of a symbol"
)]
struct Sym {
    name: String,
    net: bool,
    /// Whether a variable has x and z values; a two-state variable starts at 0.
    four_state: bool,
    /// An input port drives the symbol.
    input: bool,
    sig: SigId,
    width: u32,
    pieces: BTreeMap<u32, Piece>,
    /// Pieces of a net that three-state drivers may share: they may overlap each other and the
    /// plain pieces, and the overlapping bits are resolved (6.6.1).
    multi: Vec<(u32, Piece)>,
    joined: bool,
    /// The value of a variable no driver covers: its initial value (IEEE 1800-2023 6.8, 7.2.2),
    /// else the default of Table 6-7.
    init: Option<Bits4>,
    /// The ranges, by their lowest bit, that several continuous assignments of one constant
    /// drive (`EQV0193` for a variable).
    merged: BTreeMap<u32, Merged>,
}

impl Sym {
    /// Whether the drivers cover every bit.
    fn covered(&self) -> bool {
        let mut next = 0u32;
        for (lo, p) in &self.pieces {
            if *lo > next {
                return false;
            }
            next = next.max(lo + p.width);
        }
        next >= self.width && !self.pieces.is_empty()
    }
}

/// An item of the declaration walk, mapped once all bodies are declared.
#[derive(Clone, Copy, Debug)]
enum Raw {
    /// A continuous assignment: the `Assignment` node.
    Assign(NodeId),
    /// The assignment of a net declaration: the net and the initializer.
    NetInit(NodeId, NodeId),
    /// An instance: the node, its name in the body and the index of the callee body.
    Inst(NodeId, usize),
    /// A procedural block.
    Proc(NodeId),
    /// A function or task.
    Sub(NodeId),
    /// An instance of a module the compilation does not define.
    Cell(NodeId),
    /// An instance of a module that a black-box entry makes library cells: the position of the
    /// entry in the library.
    BlackBox(NodeId, usize),
    /// A variable with an initial value.
    VarInit(NodeId),
}

/// The state of the mapping of one body. The mapping modules for procedural blocks, cells and the
/// like get it to read expressions through [`BodyMap::ctx`] and to register what they drive with
/// [`BodyMap::drive`].
pub struct BodyMap<'a> {
    /// The expression context: the AST, the module under construction and the symbol signals.
    pub ctx: ExprCtx<'a>,
    syms: BTreeMap<NodeId, Sym>,
    raw: Vec<(Raw, String)>,
    ports: Vec<PortRec>,
    /// Variables with a non-constant initial value and their description, decided at the end.
    deferred_inits: Vec<(NodeId, String)>,
    /// Variables a combinational block assigns on some paths only, decided at the end.
    latches: Vec<PendingLatch>,
    /// The interface instances this body declares, with the symbol of each net and variable by
    /// name (their signals are signals of the body).
    local_ifaces: BTreeMap<NodeId, BTreeMap<String, NodeId>>,
    /// The modport that the instance of this body gives each of its connected interface ports, if
    /// any, by port name.
    iface_conns: BTreeMap<String, Option<NodeId>>,
    /// The elements of the interface ports of this body: by the port and the position from the
    /// lowest index in each dimension, the symbol of each member of the modport.
    iface_in: BTreeMap<(NodeId, Vec<u32>), BTreeMap<String, NodeId>>,
    /// For an instance that is an element of an array of instances: its place from the left in
    /// each dimension and the number of places there.
    inst_place: BTreeMap<NodeId, Vec<(usize, usize)>>,
    /// The next key for a member of an interface that no name of the file reaches. Such a key is
    /// not a node of the AST.
    next_key: u32,
    /// The continuous assignments that drive a piece, by [`Piece::cont`]: the `Assignment`
    /// node and the path of its generate scope (empty at the body level).
    conts: Vec<(NodeId, String)>,
    /// The assignments and net declarations with a drive strength: the `Assignment` node or the
    /// symbol of the net, and the place of the driver.
    with_strength: BTreeMap<NodeId, String>,
    /// The ranges those drive, by symbol: `(lowest bit, end, three-state, place)`.
    strengths: BTreeMap<NodeId, Vec<(u32, u32, bool, String)>>,
    /// The symbols of the output ports, for a body that is not the top module: a parent can
    /// drive their nets too.
    outer: BTreeSet<NodeId>,
    /// The variables that several plain `always` blocks on a clock edge write, with those that are
    /// mapped so far. Their registers are made when the variable is joined.
    pub(super) shared: BTreeMap<NodeId, Vec<proc_ff::Writer>>,
    /// The registers whose reset value is a signal of this body.
    pub(super) loaded: Vec<reset::Loaded>,
    /// For each register with an asynchronous reset the signal that the reset branch assigns to its variable: what
    /// the branch reads, also where the reset value is folded to a constant.
    pub(super) reset_reads: Vec<(usize, SigId)>,
}

/// A continuous assignment that drives a piece: the `Assignment` node and the path of its
/// generate scope.
struct ContSrc {
    node: NodeId,
    scope: String,
}

/// Continuous drivers of one range of a variable that give the same defined constant
/// (`EQV0193`).
#[derive(Debug)]
struct Merged {
    bits: Bits4,
    /// `file:line:column` and the scope of every driver, in mapping order.
    drivers: Vec<String>,
}

/// A variable that a combinational block assigns on some paths only: a latch if anything reads
/// it, else dropped.
struct PendingLatch {
    symbol: NodeId,
    /// `EQV0122` at the block, for the case that the variable is read.
    error: Diagnostic,
    /// `file:line:column` of the declaration of the variable and of the block.
    declared: String,
    block: String,
}

/// Whether the seeded fault of [`BodyMap::merge_same_constant`] is on.
#[cfg(feature = "mutation-controls")]
fn merges_any_constant(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::MergesAnyConstant)
}

#[cfg(not(feature = "mutation-controls"))]
fn merges_any_constant(_rules: Rules) -> bool {
    false
}

impl<'a> BodyMap<'a> {
    fn new(ast: &'a Ast, name: &str) -> BodyMap<'a> {
        BodyMap {
            ctx: ExprCtx::new(
                ast,
                Module {
                    name: name.to_owned(),
                    ports: Vec::new(),
                    sigs: Vec::new(),
                    nodes: Vec::new(),
                    regs: Vec::new(),
                    latches: Vec::new(),
                    clock_gates: Vec::new(),
                    insts: Vec::new(),
                },
            ),
            syms: BTreeMap::new(),
            raw: Vec::new(),
            ports: Vec::new(),
            deferred_inits: Vec::new(),
            latches: Vec::new(),
            local_ifaces: BTreeMap::new(),
            iface_conns: BTreeMap::new(),
            iface_in: BTreeMap::new(),
            inst_place: BTreeMap::new(),
            next_key: u32::try_from(ast.nodes().len()).unwrap_or(u32::MAX),
            conts: Vec::new(),
            with_strength: BTreeMap::new(),
            strengths: BTreeMap::new(),
            outer: BTreeSet::new(),
            shared: BTreeMap::new(),
            loaded: Vec::new(),
            reset_reads: Vec::new(),
        }
    }

    /// The symbol of the member `name` of the interface port element or instance `base`: the one
    /// its names in the module use, or a new key if there is no name.
    fn iface_symbol(&mut self, base: NodeId, pos: &[u32], name: &str) -> R<NodeId> {
        if let Some(id) = self.ctx.ast.ifaces.symbol(base, pos, name) {
            return Ok(id);
        }
        let key = NodeId(self.next_key);
        self.next_key = self
            .next_key
            .checked_add(1)
            .filter(|k| *k < proc_loop::FLAG_KEY_FLOOR)
            .ok_or_else(|| internal("too many interface signals".to_owned()))?;
        Ok(key)
    }

    /// Records a variable whose initial value is not a constant: `EQV0190` or `EQV0191` once the
    /// body is mapped ([`BodyMap::settle_deferred_inits`]).
    pub(crate) fn defer_init(&mut self, symbol: NodeId, what: String) {
        self.deferred_inits.push((symbol, what));
    }

    /// Records a variable that the combinational block at `block` assigns on some paths only,
    /// with the refusal `error` (`EQV0122`) for the case that anything reads it. The block does
    /// not drive the variable. [`BodyMap::settle_latches`] decides once the body is mapped.
    pub(crate) fn defer_latch(
        &mut self,
        symbol: NodeId,
        error: Diagnostic,
        declared: String,
        block: String,
    ) {
        self.latches.push(PendingLatch {
            symbol,
            error,
            declared,
            block,
        });
    }

    /// Decides the variables of [`BodyMap::defer_latch`]. A variable that is read is an inferred
    /// latch: `EQV0122`, the first in the order the blocks were mapped. A variable that is not
    /// read is dropped with the note `EQV0192`.
    ///
    /// A variable is read if its signal is in the cone of an output port, of an input of an
    /// instance, or, through the registers, latches and clock gates, of a signal that is. The
    /// walk goes back from those signals along the drivers; a signal that only unread logic
    /// reads is not read. The reads that a constant condition removed were never mapped (see
    /// [`crate::map::proc_comb`]), so they do not count. Dropping needs no more than that:
    /// logic whose outputs nothing observes changes no observable value, so the model without
    /// the variable has the same behaviour at every output port and instance input.
    ///
    /// Cost: `O(signals + nodes)` of this module, once, and only if a variable was deferred.
    fn settle_latches(&mut self, ports: &[PortRec]) -> R<()> {
        if self.latches.is_empty() {
            return Ok(());
        }
        let m = &self.ctx.module;
        // The driver of each signal: the arguments its value depends on.
        let mut deps: Vec<Vec<SigId>> = vec![Vec::new(); m.sigs.len()];
        for n in &m.nodes {
            if let Some(d) = deps.get_mut(n.out.index()) {
                d.extend(n.args.iter().copied());
                if let Op::Tristate { en, d: dv } = n.op {
                    d.extend([en, dv]);
                }
            }
        }
        for r in &m.regs {
            if let Some(d) = deps.get_mut(r.q.index()) {
                d.extend([r.clk, r.d]);
                d.extend(r.en);
                d.extend(r.sync_rst.iter().map(|(s, _)| *s));
                d.extend(r.async_rst.iter().map(|(s, _, _)| *s));
            }
        }
        for (r, s) in &self.reset_reads {
            if let Some(d) = m.regs.get(*r).and_then(|r| deps.get_mut(r.q.index())) {
                d.push(*s);
            }
        }
        for l in &m.latches {
            if let Some(d) = deps.get_mut(l.q.index()) {
                d.extend([l.en, l.d]);
            }
        }
        for g in &m.clock_gates {
            if let Some(d) = deps.get_mut(g.gclk.index()) {
                d.extend([g.clk, g.en, g.te]);
            }
        }
        let mut live = vec![false; m.sigs.len()];
        let mut work: Vec<SigId> = Vec::new();
        for i in &m.insts {
            work.extend(i.conns.iter().filter(|c| c.dir == Dir::In).map(|c| c.sig));
        }
        // The ports are not in the module yet: an output port reads its internal symbol.
        for p in ports.iter().filter(|p| p.dir == Dir::Out) {
            if let Some(sym) = self.syms.get(&p.symbol) {
                work.push(sym.sig);
            }
        }
        while let Some(s) = work.pop() {
            let Some(flag) = live.get_mut(s.index()) else {
                continue;
            };
            if std::mem::replace(flag, true) {
                continue;
            }
            work.extend(deps[s.index()].iter().copied());
        }
        let ast = self.ctx.ast;
        for l in std::mem::take(&mut self.latches) {
            let Some(sym) = self.syms.get(&l.symbol) else {
                continue;
            };
            if live.get(sym.sig.index()).copied().unwrap_or(true) {
                return Err(one(l.error));
            }
            let name = ast.node(l.symbol).map_err(one)?.name.clone();
            self.ctx.notes.push(Diagnostic::new(
                EQV0192,
                format!(
                    "the unread variable `{name}` declared at {} is dropped: the combinational \
                     block at {} assigns it on some paths only and nothing reads it",
                    l.declared, l.block
                ),
            ));
        }
        Ok(())
    }

    /// Drops the variables with a non-constant initial value that nothing reads (`EQV0190`) and
    /// refuses the others (`EQV0191`). A variable whose drivers cover every bit ignores the
    /// initial value (the register rule) and gets neither; a partly driven one is decided as an
    /// undriven one. Cost: one pass over the nodes, registers, latches, clock
    /// gates and instances of the module, `O(module size)`, and a set of the read signals.
    fn settle_deferred_inits(&mut self, ports: &[PortRec]) -> R<()> {
        if self.deferred_inits.is_empty() {
            return Ok(());
        }
        let m = &self.ctx.module;
        let mut read: BTreeSet<SigId> = BTreeSet::new();
        for n in &m.nodes {
            read.extend(n.args.iter().copied());
            if let Op::Tristate { en, d } = n.op {
                read.extend([en, d]);
            }
        }
        for r in &m.regs {
            read.extend([r.clk, r.d]);
            read.extend(r.en);
            read.extend(r.sync_rst.iter().map(|(s, _)| *s));
            read.extend(r.async_rst.iter().map(|(s, _, _)| *s));
        }
        read.extend(self.reset_reads.iter().map(|(_, s)| *s));
        for l in &m.latches {
            read.extend([l.en, l.d]);
        }
        for g in &m.clock_gates {
            read.extend([g.clk, g.en, g.te]);
        }
        for i in &m.insts {
            read.extend(i.conns.iter().filter(|c| c.dir == Dir::In).map(|c| c.sig));
        }
        // The ports are not in the module yet: an output port reads its internal symbol.
        for p in ports.iter().filter(|p| p.dir == Dir::Out) {
            if let Some(sym) = self.syms.get(&p.symbol) {
                read.insert(sym.sig);
            }
        }
        for (id, what) in std::mem::take(&mut self.deferred_inits) {
            let Some(sym) = self.syms.get(&id) else {
                continue;
            };
            if sym.covered() {
                // Every bit has a driver: the initial value is never read, as for a register.
                continue;
            }
            if read.contains(&sym.sig) {
                return Err(one(Diagnostic::new(
                    EQV0191,
                    format!(
                        "the variable {what} has an initial value that is not a constant and is read"
                    ),
                )));
            }
            self.ctx.notes.push(Diagnostic::new(
                EQV0190,
                format!("the unread variable {what} with a non-constant initial value is dropped"),
            ));
        }
        Ok(())
    }

    /// The signal of a variable or net of this body.
    #[must_use]
    pub fn signal(&self, symbol: NodeId) -> Option<SigId> {
        self.syms.get(&symbol).map(|s| s.sig)
    }

    /// Registers `sig` as the driver of the bits `[lo, lo + width)` of the variable or net
    /// `symbol`. The signal is joined with the other pieces when the last driver of the symbol is
    /// mapped.
    ///
    /// # Errors
    ///
    /// `EQV0112` if a bit already has a driver, or the symbol is an input port; `EQV0139` if the
    /// piece does not fit the symbol; `EQV0143` if the symbol is not one of this body or is joined.
    pub fn drive(&mut self, symbol: NodeId, lo: u32, width: u32, sig: SigId) -> R<()> {
        self.drive_piece(symbol, lo, width, sig, false, None)
    }

    /// The driver of [`BodyMap::drive`]. `tri` says that the value has a three-state driver in it:
    /// on a net such a piece may overlap other pieces, and the overlapping bits are resolved when
    /// the symbol is joined; on a variable it is an ordinary piece. `cont` is the
    /// continuous assignment that drives the piece (an index into [`BodyMap::conts`]), `None` for
    /// any other driver.
    fn drive_piece(
        &mut self,
        symbol: NodeId,
        lo: u32,
        width: u32,
        sig: SigId,
        tri: bool,
        cont: Option<u32>,
    ) -> R<()> {
        let defined = self.ctx.is_defined(sig);
        let module = self.ctx.module.name.clone();
        let Some(sym) = self.syms.get_mut(&symbol) else {
            return Err(internal(format!(
                "module `{module}`: a driver names a symbol that is not a signal of the body"
            )));
        };
        if sym.joined {
            return Err(internal(format!(
                "module `{module}`: a driver of `{}` came after its signal was joined",
                sym.name
            )));
        }
        let hi = u64::from(lo) + u64::from(width);
        if width == 0 || hi > u64::from(sym.width) || self.ctx.width(sig) != width {
            return Err(one(Diagnostic::new(
                EQV0139,
                format!(
                    "module `{module}`: a driver of `{}` has {width} bits at {lo}, the signal has {} bits",
                    sym.name, sym.width
                ),
            )));
        }
        if tri && sym.net && !sym.input {
            sym.multi.push((
                lo,
                Piece {
                    width,
                    sig,
                    defined,
                    cont,
                },
            ));
            return Ok(());
        }
        // The bits of the new piece that an existing piece already drives (all of them for an
        // input port, which drives the whole symbol).
        let end = lo + width;
        let clash = if sym.input {
            Some((lo, end))
        } else {
            sym.pieces
                .range(..end)
                .next_back()
                .map(|(start, p)| (*start, *start + p.width))
                .filter(|(_, other_end)| *other_end > lo)
                .map(|(start, other_end)| (lo.max(start), end.min(other_end)))
        };
        if let Some((from, to)) = clash {
            if !sym.input && self.merge_same_constant(symbol, lo, width, sig, cont) {
                return Ok(());
            }
            let Some(sym) = self.syms.get(&symbol) else {
                return Err(internal(format!("module `{module}`: a symbol vanished")));
            };
            let why = if sym.input {
                "is an input port, which drives it"
            } else {
                "has more than one driver"
            };
            return Err(one(Diagnostic::new(
                EQV0112,
                format!(
                    "module `{module}`: bits {}..{from} of `{}` {why}",
                    to - 1,
                    sym.name
                ),
            )));
        }
        sym.pieces.insert(
            lo,
            Piece {
                width,
                sig,
                defined,
                cont,
            },
        );
        Ok(())
    }

    /// Whether the continuous assignment `cont` that drives `[lo, lo + width)` of the variable or net
    /// `symbol` with `sig` may share the bits with the piece that drives them already: that
    /// piece is a continuous assignment too, of exactly the same range, and both values fold to
    /// the same constant with no x or z bit. Then the new piece is dropped and its driver
    /// recorded for `EQV0193`. IEEE 1800-2023 6.5 forbids several continuous assignments to a
    /// variable; the merge is the rule of synthesis (`RTL0265`). A net may have them, and drivers of
    /// one value resolve to it, whatever their strengths (6.6.1, Table 6-2; 28.12). The constants are folded only
    /// here, on a clash.
    fn merge_same_constant(
        &mut self,
        symbol: NodeId,
        lo: u32,
        width: u32,
        sig: SigId,
        cont: Option<u32>,
    ) -> bool {
        let Some(new_cont) = cont else {
            return false;
        };
        let Some(sym) = self.syms.get(&symbol) else {
            return false;
        };
        let Some(old) = sym.pieces.get(&lo).copied() else {
            return false;
        };
        let Some(old_cont) = old.cont else {
            return false;
        };
        if old.width != width {
            return false;
        }
        let known = sym.merged.get(&lo).map(|m| m.bits.clone());
        let Some(new_bits) = self.ctx.fold(sig).filter(Bits4::is_two_valued) else {
            return false;
        };
        let old_bits = match known {
            Some(b) => b,
            None => match self.ctx.fold(old.sig).filter(Bits4::is_two_valued) {
                Some(b) => b,
                None => return false,
            },
        };
        if old_bits != new_bits && !merges_any_constant(self.ctx.rules) {
            return false;
        }
        let first = self.cont_place(old_cont);
        let next = self.cont_place(new_cont);
        let Some(sym) = self.syms.get_mut(&symbol) else {
            return false;
        };
        sym.merged
            .entry(lo)
            .or_insert_with(|| Merged {
                bits: old_bits,
                drivers: vec![first],
            })
            .drivers
            .push(next);
        true
    }

    /// `file:line:column` of the continuous assignment `cont`, and its generate scope.
    fn cont_place(&self, cont: u32) -> String {
        let Some((node, scope)) = self.conts.get(cont as usize) else {
            return String::from("an unknown position");
        };
        let at = self
            .ctx
            .ast
            .node(*node)
            .map(|n| crate::ast::place(&self.ctx.ast.files, n))
            .unwrap_or_default();
        let at = if at.is_empty() {
            String::from("an unknown position")
        } else {
            at
        };
        if scope.is_empty() {
            at
        } else {
            format!("{at} in `{scope}`")
        }
    }

    /// Drives the symbols of `parts` (most significant first) from the value `s`.
    fn drive_parts(
        &mut self,
        s: SigId,
        parts: &[LvPart],
        at_node: &Node,
        tri: bool,
        cont: Option<u32>,
    ) -> R<()> {
        let total: u64 = parts.iter().map(|p| u64::from(p.width)).sum();
        if u64::from(self.ctx.width(s)) != total {
            return Err(invariant(
                at_node,
                &format!(
                    "the value has {} bits, the assigned lvalue has {total}",
                    self.ctx.width(s)
                ),
            ));
        }
        let mut hi = u32::try_from(total).unwrap_or(u32::MAX);
        for p in parts {
            hi -= p.width;
            let sig = if parts.len() == 1 {
                s
            } else {
                self.ctx.emit(
                    Op::Slice {
                        lo: hi,
                        width: p.width,
                    },
                    &[s],
                    p.width,
                )?
            };
            self.drive_piece(p.symbol, p.lo, p.width, sig, tri, cont)
                .map_err(|d| crate::ast::place_unplaced(at_node, d))?;
        }
        Ok(())
    }

    /// A signal of `width` bits that nothing drives: a net is `Op::Undriven` (value x, drive
    /// 0, so the comparison sees the missing drive, IEEE 1800-2023 6.6.1), a
    /// four-state variable holds x and a two-state variable holds 0 (Table 6-7, p. 107).
    /// Pushes it on `parts` and returns whether it is defined.
    fn gap(&mut self, parts: &mut Vec<SigId>, gap: Gap<'_>) -> R<bool> {
        if gap.net {
            parts.push(self.floating(gap.width)?);
            return Ok(false);
        }
        if let Some(init) = gap.init {
            let lo = gap.lo as usize;
            let bits = init.bits()[lo..lo + gap.width as usize].to_vec();
            let known = bits.iter().all(|b| matches!(b, Bit4::Zero | Bit4::One));
            parts.push(self.ctx.constant(Bits4::new(bits))?);
            return Ok(known);
        }
        let fill = crate::map::expr::start_bit(
            self.ctx.rules,
            gap.four,
            crate::map::expr::ZeroSite::Undriven,
        );
        parts.push(self.ctx.constant(Bits4::repeat(fill, gap.width))?);
        Ok(fill != Bit4::X)
    }

    /// Sets the value a variable reads where no driver covers it (see [`Sym::init`]).
    pub(crate) fn set_initial(&mut self, symbol: NodeId, value: Bits4) {
        if let Some(sym) = self.syms.get_mut(&symbol) {
            sym.init = Some(value);
        }
    }

    /// Whether `symbol` is a variable the mapping declared, and its width.
    pub(crate) fn variable_width(&self, symbol: NodeId) -> Option<u32> {
        self.syms.get(&symbol).filter(|s| !s.net).map(|s| s.width)
    }

    /// A net of `width` bits with no driver: `Op::Undriven` (value x, known drive 0, not a z
    /// source; IEEE 1364.1-2002 5.4).
    fn floating(&mut self, width: u32) -> R<SigId> {
        let out = self.ctx.new_sig(width)?;
        self.ctx.module.nodes.push(ModelNode {
            op: Op::Undriven,
            args: Vec::new(),
            out,
        });
        Ok(out)
    }

    /// Joins the pieces of `symbol` into its signal, after the registers that several blocks write
    /// ([`proc_ff::settle_shared`]). A bit without a driver is x (a variable) or
    /// `Op::Undriven` (a net).
    fn join(&mut self, symbol: NodeId) -> R<()> {
        if let Some(writers) = self.shared.remove(&symbol) {
            proc_ff::settle_shared(self, symbol, &writers)?;
        }
        let Some(sym) = self.syms.get_mut(&symbol) else {
            return Ok(());
        };
        if sym.joined || sym.input {
            return Ok(());
        }
        sym.joined = true;
        let (sig, width, net, four) = (sym.sig, sym.width, sym.net, sym.four_state);
        let init = sym.init.take();
        let merged = std::mem::take(&mut sym.merged);
        let name = sym.name.clone();
        // A net with several drivers is legal and has their value, so there is nothing to say.
        for (lo, m) in merged.into_iter().filter(|_| !net) {
            let hi = lo + m.bits.width() - 1;
            self.ctx.notes.push(Diagnostic::new(
                EQV0193,
                format!(
                    "module `{}`: bits {hi}..{lo} of `{name}` are driven by {} continuous \
                     assignments of the same constant {}, merged into one driver; IEEE \
                     1800-2023 6.5 forbids several continuous assignments to a variable: {}",
                    self.ctx.module.name,
                    m.drivers.len(),
                    m.bits,
                    m.drivers.join(", ")
                ),
            ));
        }
        let Some(sym) = self.syms.get_mut(&symbol) else {
            return Ok(());
        };
        let mut all: Vec<(u32, Piece)> = sym.pieces.iter().map(|(k, p)| (*k, *p)).collect();
        all.extend(std::mem::take(&mut sym.multi));
        if let Some(strong) = self.strengths.remove(&symbol) {
            self.strengths_decide_nothing(symbol, &name, &strong, &all)?;
        }
        let (mut parts, defined) = self.segments(&mut all, width, net, four, init.as_ref())?;
        parts.reverse();
        self.ctx.joined.insert(sig, self.ctx.module.nodes.len());
        self.ctx.module.nodes.push(ModelNode {
            op: Op::Concat,
            args: parts,
            out: sig,
        });
        if defined {
            self.ctx.mark_defined(sig);
        }
        Ok(())
    }

    /// Checks that no strength of the drivers `strong` of the net `symbol` can decide a value
    /// (28.12): no bit of them has another driver, in this body or, for a three-state driver of
    /// an output port, in a parent. A plain driver of a port has the parent's own refusal
    /// (`EQV0112`, `EQV0333`). Cost: the drivers with a strength times all drivers of the net.
    fn strengths_decide_nothing(
        &self,
        symbol: NodeId,
        name: &str,
        strong: &[(u32, u32, bool, String)],
        all: &[(u32, Piece)],
    ) -> R<()> {
        for (lo, end, tri, at) in strong {
            // The driver itself is one of them.
            let drivers = all
                .iter()
                .filter(|(from, p)| from < end && lo < &(from + p.width))
                .count();
            if drivers > 1 {
                return Err(tristate::decides(name, at, "the net has another driver"));
            }
            if *tri && self.outer.contains(&symbol) {
                return Err(tristate::decides(
                    name,
                    at,
                    "the net is a port, which a parent can drive too",
                ));
            }
        }
        Ok(())
    }

    /// The parts of a symbol, least significant first, and whether all are defined. The pieces
    /// may overlap only where a three-state driver is involved; the bits with several drivers
    /// are joined by `Op::Resolve` (6.6.1, Table 6-2), a bit with none is a gap. Cost:
    /// `O(pieces log pieces)` plus the sum over the segments of their drivers.
    fn segments(
        &mut self,
        all: &mut [(u32, Piece)],
        width: u32,
        net: bool,
        four: bool,
        init: Option<&Bits4>,
    ) -> R<(Vec<SigId>, bool)> {
        all.sort_by_key(|(lo, _)| *lo);
        let mut bounds: BTreeSet<u32> = BTreeSet::from([0, width]);
        for (lo, p) in all.iter() {
            bounds.insert(*lo);
            bounds.insert(lo + p.width);
        }
        let bounds: Vec<u32> = bounds.into_iter().collect();
        let (mut parts, mut defined) = (Vec::new(), true);
        let (mut ahead, mut active) = (0usize, Vec::<usize>::new());
        for w in bounds.windows(2) {
            let (s, e) = (w[0], w[1]);
            while ahead < all.len() && all[ahead].0 <= s {
                active.push(ahead);
                ahead += 1;
            }
            active.retain(|k| all[*k].0 + all[*k].1.width > s);
            let seg = e - s;
            let mut ops = Vec::with_capacity(active.len());
            for k in &active {
                let (lo, p) = all[*k];
                ops.push(if lo == s && p.width == seg {
                    p.sig
                } else {
                    self.ctx.emit(
                        Op::Slice {
                            lo: s - lo,
                            width: seg,
                        },
                        &[p.sig],
                        seg,
                    )?
                });
            }
            match ops.as_slice() {
                [] => {
                    defined &= self.gap(
                        &mut parts,
                        Gap {
                            net,
                            four,
                            lo: s,
                            width: seg,
                            init,
                        },
                    )?;
                }
                [only] => {
                    parts.push(*only);
                    defined &= all[active[0]].1.defined;
                }
                _ => {
                    let out = self.ctx.new_sig(seg)?;
                    self.ctx.module.nodes.push(ModelNode {
                        op: Op::Resolve,
                        args: ops,
                        out,
                    });
                    parts.push(out);
                    defined = false;
                }
            }
        }
        Ok((parts, defined))
    }
}

/// What a gap in the drivers of a symbol reads.
#[derive(Clone, Copy)]
struct Gap<'a> {
    net: bool,
    four: bool,
    /// The first bit of the gap and its width.
    lo: u32,
    width: u32,
    /// The initial value of the whole symbol.
    init: Option<&'a Bits4>,
}

/// A port of a body.
#[derive(Clone, Debug)]
struct PortRec {
    /// For an element of an unpacked array port: where it sits among the elements.
    group: Option<Group>,
    plain: String,
    name: DeclName,
    dir: Dir,
    symbol: NodeId,
    sig: SigId,
    width: u32,
}

/// An element port of an unpacked array port: the records of one array port are consecutive,
/// the first element (the most significant bits of the array) first.
#[derive(Clone, Copy, Debug)]
struct Group {
    /// The index of the first record of the array port.
    start: usize,
    /// The number of element ports.
    count: usize,
    /// The lowest bit of the element in the signal of the array.
    lo: u32,
    /// The width of the whole array.
    total: u32,
}

/// What the mapping of the parents needs to know about a body.
#[derive(Default)]
struct BodyInfo {
    ports: Vec<PortRec>,
    by_plain: BTreeMap<String, usize>,
    /// For each port: whether every instance connects it from a defined signal.
    defined_in: Vec<bool>,
    children: Vec<usize>,
}

/// The body of the top instance `top` and what its interface ports are connected to: an instance
/// that slang makes for each. It says the modport and the types, and what is in it is not part of
/// the design.
fn top_instance(ast: &Ast, top: &str) -> R<(NodeId, BTreeMap<String, Option<NodeId>>)> {
    for id in ast.root_members() {
        let n = ast.node(id).map_err(one)?;
        if n.kind == "Instance" && n.name == top {
            return Ok((body_of(ast, n)?, iface_conns_of(ast, n)?));
        }
    }
    Err(one(Diagnostic::new(
        EQV0141,
        format!("the AST has no top instance named `{top}`"),
    )))
}

/// The ports of the module of a body.
fn model_ports(info: &BodyInfo) -> Vec<Port> {
    let port = |p: &PortRec| Port {
        name: p.name.clone(),
        dir: p.dir,
        sig: p.sig,
    };
    info.ports.iter().map(port).collect()
}

/// The discovery of the bodies.
struct Disc<'a> {
    ast: &'a Ast,
    cells: Option<&'a CellLib>,
    by_body: BTreeMap<NodeId, usize>,
    bms: Vec<Option<BodyMap<'a>>>,
    infos: Vec<BodyInfo>,
}

fn discover(
    d: &mut Disc<'_>,
    body_id: NodeId,
    depth: u32,
    ifaces: BTreeMap<String, Option<NodeId>>,
) -> R<usize> {
    if let Some(&i) = d.by_body.get(&body_id) {
        return Ok(i);
    }
    if depth > MAX_HIERARCHY_DEPTH {
        return Err(one(Diagnostic::new(
            EQV0146,
            "the module hierarchy nests too deeply for the mapping",
        )));
    }
    let ast = d.ast;
    let body = ast.node(body_id).map_err(one)?;
    let i = d.bms.len();
    d.bms.push(None);
    d.infos.push(BodyInfo::default());
    d.by_body.insert(body_id, i);
    let mut bm = BodyMap::new(ast, &body.name);
    bm.iface_conns = ifaces;
    let mut path = Vec::new();
    declare_scope(d, &mut bm, i, body, &mut path, depth, 0)?;
    refuse_no_body(&bm, body, depth)?;
    // The ports: the internal symbols are declared now.
    let mut recs = std::mem::take(&mut bm.ports);
    let mut seen_symbols = BTreeSet::new();
    for r in &mut recs {
        if let Some(g) = r.group {
            let Some(sym) = bm.syms.get_mut(&r.symbol) else {
                return Err(one(Diagnostic::new(
                    EQV0145,
                    format!(
                        "the internal symbol of port `{}` is not a member of the body",
                        r.plain
                    ),
                )));
            };
            if sym.width != g.total || (r.dir == Dir::In && !sym.pieces.is_empty()) {
                return Err(one(Diagnostic::new(
                    EQV0139,
                    format!(
                        "port `{}` has {} bits, its internal symbol has {}",
                        r.plain, g.total, sym.width
                    ),
                )));
            }
            if r.dir == Dir::In {
                sym.input = true;
            }
            r.sig = bm.ctx.new_sig(r.width)?;
            seen_symbols.insert(r.symbol);
            continue;
        }
        let Some(sym) = bm.syms.get_mut(&r.symbol) else {
            return Err(one(Diagnostic::new(
                EQV0145,
                format!(
                    "the internal symbol of port `{}` is not a member of the body",
                    r.plain
                ),
            )));
        };
        if !seen_symbols.insert(r.symbol) {
            return Err(one(Diagnostic::new(
                EQV0142,
                format!(
                    "module `{}`: port `{}` names an internal symbol that another port has",
                    body.name, r.plain
                ),
            )));
        }
        if sym.width != r.width {
            return Err(one(Diagnostic::new(
                EQV0139,
                format!(
                    "port `{}` has {} bits, its internal symbol has {}",
                    r.plain, r.width, sym.width
                ),
            )));
        }
        r.sig = sym.sig;
        if r.dir == Dir::In {
            sym.input = true;
        }
    }
    if depth > 0 {
        bm.outer = recs
            .iter()
            .filter(|r| r.dir == Dir::Out)
            .map(|r| r.symbol)
            .collect();
    }
    let info = &mut d.infos[i];
    info.by_plain = recs
        .iter()
        .enumerate()
        .filter(|(k, r)| r.group.is_none_or(|g| g.start == *k))
        .map(|(k, r)| (r.plain.clone(), k))
        .collect();
    info.defined_in = vec![true; recs.len()];
    info.ports = recs;
    d.bms[i] = Some(bm);
    Ok(i)
}

/// Refuses the instantiated module `body` when it declares an output and has nothing that could drive
/// it (`EQV0184`): no item to map and no symbol with a value of its own.
fn refuse_no_body(bm: &BodyMap<'_>, body: &Node, depth: u32) -> R<()> {
    // Nothing instantiates the top.
    if depth == 0 || !bm.raw.is_empty() {
        return Ok(());
    }
    let mut output = false;
    for (_, m) in members(bm.ctx.ast, body)? {
        output |=
            m.kind == "Port" && matches!(m.get("direction"), Some(Value::Str(d)) if d == "Out");
        let is_object = matches!(m.kind.as_str(), "Port" | "Net" | "Variable");
        if is_object && matches!(m.get("initializer"), Some(Value::Node(_))) {
            return Ok(());
        }
    }
    if !output {
        return Ok(());
    }
    Err(one(Diagnostic::new(
        EQV0184,
        format!(
            "module `{}` is instantiated and has an output, but no body, so nothing drives the \
             output; bind it to a library cell with an entry of `black_boxes`",
            body.name
        ),
    )
    .with_payload(crate::ast::at_payload(body))))
}

/// Walks the members of `scope`: declares the signals and ports and records what must be mapped
/// later. `path` is the generate blocks around the scope.
fn declare_scope<'a>(
    d: &mut Disc<'a>,
    bm: &mut BodyMap<'a>,
    body_idx: usize,
    scope: &Node,
    path: &mut Vec<sc_equiv_model::ir::NamePiece>,
    depth: u32,
    nest: u32,
) -> R<()> {
    if nest > MAX_GENERATE_DEPTH {
        return Err(one(Diagnostic::new(
            EQV0146,
            "generate blocks nest too deeply for the mapping",
        )));
    }
    let ast = d.ast;
    for (id, m) in members(ast, scope)? {
        match m.kind.as_str() {
            "Port" => declare_port(bm, m)?,
            "Net" | "Variable" => declare_signal(bm, id, m, path)?,
            "ContinuousAssign" => {
                let a = ast.child(m, "assignment").map_err(one)?;
                let Some(a) = a else {
                    return Err(malformed(m, "assignment"));
                };
                let Some(Value::Node(aid)) = m.get("assignment") else {
                    return Err(malformed(m, "assignment"));
                };
                if a.kind != "Assignment" {
                    return Err(unsupported(a, "a continuous assignment of another form"));
                }
                if tristate::has_strength(m)? {
                    bm.with_strength
                        .insert(*aid, crate::ast::place(&ast.files, m));
                }
                init::note_delay(&mut bm.ctx, m);
                let scope = path
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(".");
                bm.raw.push((Raw::Assign(*aid), scope));
            }
            "Instance" => {
                if is_interface(ast, body_of(ast, m)?) {
                    let piece = name_piece(&m.name, Vec::new());
                    declare_iface_instance(d, bm, body_idx, id, m, piece, path, depth, nest)?;
                    continue;
                }
                if let Some(entry) = cells::black_box_entry(ast, d.cells, m)? {
                    bm.raw
                        .push((Raw::BlackBox(id, entry), qualified(path, &m.name)));
                    continue;
                }
                let callee = discover(d, body_of(ast, m)?, depth + 1, iface_conns_of(ast, m)?)?;
                d.infos[body_idx].children.push(callee);
                bm.raw
                    .push((Raw::Inst(id, callee), qualified(path, &m.name)));
            }
            "InstanceArray" => {
                let at = &mut ArrayAt::default();
                declare_inst_array(d, bm, body_idx, &m.name, m, path, depth, nest, at)?;
            }
            "UninstantiatedDef" => bm.raw.push((Raw::Cell(id), qualified(path, &m.name))),
            "ProceduralBlock" => bm.raw.push((Raw::Proc(id), String::new())),
            "Subroutine" => bm.raw.push((Raw::Sub(id), String::new())),
            "GenerateBlockArray" => declare_array(d, bm, body_idx, m, path, depth, nest + 1)?,
            "GenerateBlock" | "StatementBlock" => {
                if matches!(m.get("isUninstantiated"), Some(Value::Bool(true))) {
                    continue;
                }
                let named = !m.name.is_empty();
                if named {
                    path.push(name_piece(&m.name, Vec::new()));
                }
                declare_scope(d, bm, body_idx, m, path, depth, nest + 1)?;
                if named {
                    path.pop();
                }
            }
            // A modport is read through the interface port that uses it.
            "Parameter" | "TypeParameter" | "TypeAlias" | "EnumType" | "EnumValue"
            | "TransparentMember" | "Genvar" | "Iterator" | "WildcardImport" | "ExplicitImport"
            | "EmptyMember" | "Modport" => {}
            "InterfacePort" => declare_iface_port(bm, id, m)?,
            "MultiPort" => {
                iface::map_member(bm, m)?;
            }
            _ => {
                return Err(unsupported(
                    m,
                    "a member of a module body the mapping does not read",
                ));
            }
        }
    }
    Ok(())
}

/// A loop generate construct: one block for each iteration, named by the value of the loop
/// variable (27.4, p. 733).
fn declare_array<'a>(
    d: &mut Disc<'a>,
    bm: &mut BodyMap<'a>,
    body_idx: usize,
    array: &Node,
    path: &mut Vec<sc_equiv_model::ir::NamePiece>,
    depth: u32,
    nest: u32,
) -> R<()> {
    let ast = d.ast;
    let items = members(ast, array)?;
    // The name of the loop variable: a `genvar` declared in the loop is a member of the array;
    // one declared in the scope around it (27.4: `genvar k; for (k = 0; ...)`) is not, and the
    // array names it by the link `loopVariable`.
    let genvar_name = match items.iter().find(|(_, m)| m.kind == "Genvar") {
        Some((_, g)) => g.name.clone(),
        None => match array.get("loopVariable") {
            Some(Value::Link(l)) => l.name.clone(),
            _ => return Err(malformed(array, "loopVariable")),
        },
    };
    for (_, block) in items.iter().filter(|(_, m)| m.kind == "GenerateBlock") {
        if matches!(block.get("isUninstantiated"), Some(Value::Bool(true))) {
            continue;
        }
        let mut index = None;
        for (_, p) in members(ast, block)? {
            if p.kind == "Parameter" && p.name == genvar_name {
                if let Some(Value::Const(c)) = p.get("value") {
                    index = c.parse::<i64>().ok();
                }
                break;
            }
        }
        let Some(index) = index else {
            return Err(malformed(block, "members"));
        };
        path.push(name_piece(&array.name, vec![Selector::Index(index)]));
        declare_scope(d, bm, body_idx, block, path, depth, nest)?;
        path.pop();
    }
    Ok(())
}

/// An instance array (23.3.2): one instance for each element, named by the declared index, in
/// the order of the declared range. `outer` is the place in the enclosing arrays. An element that
/// is an interface instance is declared as a single one is, named with its index (`x[1].d`).
#[allow(clippy::too_many_arguments, reason = "one walk")]
fn declare_inst_array<'a>(
    d: &mut Disc<'a>,
    bm: &mut BodyMap<'a>,
    body_idx: usize,
    name: &str,
    array: &Node,
    path: &mut Vec<sc_equiv_model::ir::NamePiece>,
    depth: u32,
    nest: u32,
    outer: &mut ArrayAt,
) -> R<()> {
    let ast = d.ast;
    let range = match array.get("range") {
        Some(Value::Str(s)) => crate::map::expr::parse_range(s),
        _ => None,
    };
    let Some((left, right)) = range else {
        return Err(malformed(array, "range"));
    };
    let items = members(ast, array)?;
    if u128::try_from(items.len()).ok()
        != Some((i128::from(left) - i128::from(right)).unsigned_abs() + 1)
    {
        return Err(malformed(array, "members"));
    }
    for (pos, (id, m)) in items.iter().enumerate() {
        let pos = i64::try_from(pos).map_err(|_| malformed(array, "members"))?;
        // slang lists the elements by increasing index.
        outer.sels.push(Selector::Index(left.min(right) + pos));
        let from_low = usize::try_from(pos).unwrap_or(usize::MAX);
        let dim = iface::Dim::new((left, right));
        outer.place.push((dim.flip(from_low), dim.len()));
        bm.inst_place.insert(*id, outer.place.clone());
        match m.kind.as_str() {
            "Instance" => {
                let piece = name_piece(name, outer.sels.clone());
                if is_interface(ast, body_of(ast, m)?) {
                    declare_iface_instance(d, bm, body_idx, *id, m, piece, path, depth, nest)?;
                    outer.pop();
                    continue;
                }
                if let Some(entry) = cells::black_box_entry(ast, d.cells, m)? {
                    bm.raw.push((
                        Raw::BlackBox(*id, entry),
                        qualified(path, &piece.to_string()),
                    ));
                    outer.pop();
                    continue;
                }
                let callee = discover(d, body_of(ast, m)?, depth + 1, iface_conns_of(ast, m)?)?;
                d.infos[body_idx].children.push(callee);
                bm.raw
                    .push((Raw::Inst(*id, callee), qualified(path, &piece.to_string())));
            }
            "InstanceArray" => {
                declare_inst_array(d, bm, body_idx, name, m, path, depth, nest, outer)?;
            }
            _ => return Err(unsupported(m, "a member of an instance array")),
        }
        outer.pop();
    }
    Ok(())
}

/// Where a walk is in an array of instances of one or more dimensions, the outermost first.
#[derive(Default)]
struct ArrayAt {
    /// The declared indices.
    sels: Vec<Selector>,
    /// The place from the left and the number of places.
    place: Vec<(usize, usize)>,
}

impl ArrayAt {
    fn pop(&mut self) {
        self.sels.pop();
        self.place.pop();
    }
}

/// The modport the link `modport` of a connection names, found by its name among the members of
/// the body of the interface instance: slang writes the body of instances with equal parameters
/// once, and the modport of a later instance is a symbol the file does not hold.
fn find_modport(ast: &Ast, iface: NodeId, link: &crate::ast::Link) -> R<NodeId> {
    let inst = ast.node(iface).map_err(one)?;
    let body = ast.node(body_of(ast, inst)?).map_err(one)?;
    members(ast, body)?
        .into_iter()
        .find(|(_, m)| m.kind == "Modport" && m.name == link.name)
        .map(|(id, _)| id)
        .ok_or_else(|| malformed(inst, "members"))
}

/// The modports an instance connects to the interface ports of its body, by port name.
fn iface_conns_of(ast: &Ast, inst: &Node) -> R<BTreeMap<String, Option<NodeId>>> {
    let mut out = BTreeMap::new();
    let Some(Value::List(list)) = inst.get("connections") else {
        return Ok(out);
    };
    for c in list {
        let Value::Obj(fields) = c else { continue };
        let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        if !matches!(field("ifaceInstance"), Some(Value::Link(_))) {
            continue;
        }
        let Some(Value::Node(pid)) = field("port") else {
            return Err(malformed(inst, "connections"));
        };
        let port = ast.node(*pid).map_err(one)?;
        let inst_id = iface::first_instance(
            ast,
            port,
            field("iface").ok_or_else(|| malformed(inst, "connections"))?,
        )?;
        let modport = match field("modport") {
            Some(Value::Link(m)) => Some(find_modport(ast, inst_id, m)?),
            _ => None,
        };
        out.insert(port.name.clone(), modport);
    }
    Ok(out)
}

/// An interface instance (25.3) in the body that instantiates it: its signals are signals of the
/// body, named by the instance (`bus.data`, `x[1].data` for the piece of an array element), the
/// input ports it has are driven by the connections, and the modules connected to it read and
/// drive them through their modports.
///
/// `EQV0162` for a port that is not an input and for an interface port: the interface that the
/// connection of the instance names would be a second name of its signals.
#[allow(clippy::too_many_arguments, reason = "one walk")]
fn declare_iface_instance<'a>(
    d: &mut Disc<'a>,
    bm: &mut BodyMap<'a>,
    body_idx: usize,
    id: NodeId,
    inst: &Node,
    piece: sc_equiv_model::ir::NamePiece,
    path: &mut Vec<sc_equiv_model::ir::NamePiece>,
    depth: u32,
    nest: u32,
) -> R<()> {
    let ast = d.ast;
    let body = ast.node(body_of(ast, inst)?).map_err(one)?;
    let mut signals = BTreeMap::new();
    for (mid, p) in members(ast, body)? {
        let why = match p.kind.as_str() {
            "Port" if !matches!(p.get("direction"), Some(Value::Str(k)) if k == "In") => {
                "which is not an input"
            }
            "InterfacePort" => "which is an interface port",
            "Net" | "Variable" => {
                signals.insert(p.name.clone(), mid);
                continue;
            }
            _ => continue,
        };
        return Err(one(Diagnostic::new(
            EQV0162,
            format!(
                "the interface `{piece}` has the port `{}`, {why}{}",
                p.name,
                at(&bm.ctx.ast.files, p)
            ),
        )));
    }
    let name = piece.to_string();
    path.push(piece);
    let r = if ast.ifaces.owns_body(id) {
        let before = bm.ports.len();
        declare_scope(d, bm, body_idx, body, path, depth, nest + 1).and_then(|()| {
            // The ports of the interface are nets of the body, driven by the connections.
            let ports = bm.ports.split_off(before);
            let of = ports.iter().map(|r| (r.symbol, r.symbol)).collect();
            iface_port_drivers(bm, &name, inst, body, &of)
        })
    } else {
        declare_iface_copy(bm, id, &name, body, path).and_then(|alias| {
            for key in signals.values_mut() {
                if let Some(k) = alias.get(key) {
                    *key = *k;
                }
            }
            iface_port_drivers(bm, &name, inst, body, &alias)
        })
    };
    path.pop();
    r?;
    bm.local_ifaces.insert(id, signals);
    Ok(())
}

/// Drives the input ports of an interface instance from its connections. `signals` gives the
/// signal of the module for each internal symbol of a port of the interface.
fn iface_port_drivers(
    bm: &mut BodyMap<'_>,
    name: &str,
    inst: &Node,
    body: &Node,
    signals: &BTreeMap<NodeId, NodeId>,
) -> R<()> {
    let ast = bm.ctx.ast;
    let list = match inst.get("connections") {
        Some(Value::List(list)) => list.as_slice(),
        _ => &[],
    };
    for c in list {
        let Value::Obj(fields) = c else { continue };
        let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        let (Some(Value::Node(pid)), Some(Value::Node(e))) = (field("port"), field("expr")) else {
            continue;
        };
        let port = ast.node(*pid).map_err(one)?;
        // The port of the same name in the shared body names the internal symbol (the port of
        // this connection is a symbol the file may not hold).
        let own = members(ast, body)?
            .into_iter()
            .find(|(_, m)| m.kind == "Port" && m.name == port.name)
            .ok_or_else(|| malformed(port, "port"))?
            .1;
        let real = link_of(ast, own, "internalSymbol")?;
        let Some(&key) = signals.get(&real) else {
            return Err(one(Diagnostic::new(
                EQV0163,
                format!(
                    "the port `{}` of the interface `{name}` is not a net or variable of its \
                     body{}",
                    port.name,
                    at(&bm.ctx.ast.files, own)
                ),
            )));
        };
        bm.raw.push((Raw::NetInit(key, *e), String::new()));
    }
    Ok(())
}

/// A later interface instance with the body of an earlier one in the same module (equal
/// parameters, as the elements of an array have): its nets and variables are declared again under
/// the symbols that the names of this instance use. The rest of the body has to be declarations;
/// logic in it is `EQV0163`. The result gives the symbol for each net and variable of the body.
fn declare_iface_copy(
    bm: &mut BodyMap<'_>,
    id: NodeId,
    name: &str,
    body: &Node,
    path: &[sc_equiv_model::ir::NamePiece],
) -> R<BTreeMap<NodeId, NodeId>> {
    let ast = bm.ctx.ast;
    let mut alias = BTreeMap::new();
    for (mid, m) in members(ast, body)? {
        match m.kind.as_str() {
            "Net" | "Variable" => {
                let key = bm.iface_symbol(id, &[], &m.name)?;
                declare_signal_as(bm, mid, key, m, path)?;
                alias.insert(mid, key);
            }
            "Port" | "Modport" | "Parameter" | "TypeParameter" | "TypeAlias" | "EnumType"
            | "EnumValue" | "TransparentMember" | "Genvar" | "Iterator" | "WildcardImport"
            | "ExplicitImport" | "EmptyMember" => {}
            _ => {
                return Err(one(Diagnostic::new(
                    EQV0163,
                    format!(
                        "the interface `{name}` has a member of kind `{}` and is instantiated \
                         again with the same parameters{}",
                        m.kind,
                        at(&bm.ctx.ast.files, m)
                    ),
                )));
            }
        }
    }
    Ok(alias)
}

/// The net types the mapping reads: `wire` and `tri`, without a charge strength.
fn check_net(ast: &Ast, net: &Node) -> R<()> {
    let Some(nt) = ast.child(net, "netType").map_err(one)? else {
        return Err(malformed(net, "netType"));
    };
    tristate::refuse_net_type(net, &nt.name)?;
    tristate::has_strength(net)?;
    if nt.name != "wire" && nt.name != "tri" {
        return Err(unsupported(
            net,
            &format!(
                "a net of type `{}`; only `wire` and `tri` are mapped",
                nt.name
            ),
        ));
    }
    Ok(())
}

/// The name of the element at the places `place` from the left of the interface port `port`: the
/// port with its declared indices (`p`, `p[2]`, `p[1][0]`).
fn iface_piece(port: &Node, dims: &[iface::Dim], place: &[usize]) -> sc_equiv_model::ir::NamePiece {
    name_piece(
        &port.name,
        dims.iter()
            .zip(place)
            .map(|(d, k)| Selector::Index(d.index(*k)))
            .collect(),
    )
}

/// The direction of the member `mp` of `modport` for the interface port `port`: `EQV0161` for a
/// member that is no input or output port, `EQV0165` for one that names an expression.
fn modport_dir(ast: &Ast, port: &Node, modport: &Node, mp: &Node) -> R<Dir> {
    if mp.kind == "ModportPort" && !matches!(mp.get("internalSymbol"), Some(Value::Link(_))) {
        return Err(one(Diagnostic::new(
            EQV0165,
            format!(
                "the member `{}` of the modport `{}` of the interface port `{}` is an \
                 expression, not a signal of the interface{}",
                mp.name,
                modport.name,
                port.name,
                at(&ast.files, mp)
            ),
        )));
    }
    match (mp.kind.as_str(), mp.get("direction")) {
        ("ModportPort", Some(Value::Str(k))) if k == "In" => Ok(Dir::In),
        ("ModportPort", Some(Value::Str(k))) if k == "Out" => Ok(Dir::Out),
        _ => Err(one(Diagnostic::new(
            EQV0161,
            format!(
                "the modport `{}` of the interface port `{}` has the member `{}` ({}), \
                 which is not an input or output port{}",
                modport.name,
                port.name,
                mp.name,
                mp.kind,
                at(&ast.files, mp)
            ),
        ))),
    }
}

/// An interface port of the body: one port of the body for each member of the modport, named
/// `<port>.<member>`, an input for an input member and an output for an output member (25.5), and
/// for an array of interface ports the same for each element (`<port>[<i>].<member>`), from the
/// left. The symbols of the members are those that the names of the body use
/// ([`crate::iface_refs`]).
///
/// `EQV0160` without a modport or a connection, `EQV0161` for a member that is not an input or
/// output port, `EQV0165` for a member that names an expression.
fn declare_iface_port(bm: &mut BodyMap<'_>, id: NodeId, m: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let Some(conn) = bm.iface_conns.get(&m.name).copied() else {
        return Err(one(Diagnostic::new(
            EQV0160,
            format!(
                "the interface port `{}` has no connected interface instance{}",
                m.name,
                at(&bm.ctx.ast.files, m)
            ),
        )));
    };
    let Some(modport) = conn else {
        return Err(one(Diagnostic::new(
            EQV0160,
            format!(
                "the interface port `{}` names no modport{}",
                m.name,
                at(&bm.ctx.ast.files, m)
            ),
        )));
    };
    let modport = ast.node(modport).map_err(one)?;
    let dims = iface::port_dims(m)?;
    let sizes: Vec<usize> = dims.iter().map(|d| d.len()).collect();
    for place in iface::places(&sizes) {
        let pos: Vec<u32> = place
            .iter()
            .zip(&dims)
            .map(|(k, d)| u32::try_from(d.flip(*k)).unwrap_or(u32::MAX))
            .collect();
        let piece = iface_piece(m, &dims, &place);
        let mut by_name = BTreeMap::new();
        for (_, mp) in members(ast, modport)? {
            let dir = modport_dir(ast, m, modport, mp)?;
            // The member is a net when the interface declares it as one (6.5): its drivers
            // resolve by the net rules and a bit nobody drives is undriven, not x.
            let internal = ast.node(link_of(ast, mp, "internalSymbol")?).map_err(one)?;
            let net = internal.kind == "Net";
            if net {
                check_net(ast, internal)?;
            }
            let ty = bm.ctx.type_of(mp)?;
            let sig = bm.ctx.new_sig(ty.width)?;
            let name = bm
                .ctx
                .decl_name(mp, &[piece.clone(), name_piece(&mp.name, Vec::new())])?;
            if let Some(s) = bm.ctx.module.sigs.get_mut(sig.index()) {
                s.name = Some(name.clone());
            }
            let plain = format!("{piece}.{}", mp.name);
            let key = bm.iface_symbol(id, &pos, &mp.name)?;
            bm.ctx.symbols.insert(key, sig);
            bm.syms.insert(
                key,
                Sym {
                    name: plain.clone(),
                    net,
                    four_state: ty.four_state,
                    input: false,
                    sig,
                    width: ty.width,
                    pieces: BTreeMap::new(),
                    multi: Vec::new(),
                    joined: false,
                    merged: BTreeMap::new(),
                    init: None,
                },
            );
            if dir == Dir::Out && !net {
                // A bit the body leaves undriven reads the initial value of the interface
                // variable (6.8), as for the variable itself.
                init::map_variable_init_from(bm, key, internal)?;
            }
            bm.ports.push(PortRec {
                group: None,
                plain,
                name,
                dir,
                symbol: key,
                sig: SigId(0),
                width: ty.width,
            });
            by_name.insert(mp.name.clone(), key);
        }
        bm.iface_in.insert((id, pos), by_name);
    }
    Ok(())
}

/// The connections of an instance to one interface port of the callee, for each element of the
/// port and each member of the modport: the callee port `<port>.<member>` is connected to the
/// symbol of the member in this body, an interface instance of the body or an interface port of
/// it ([`iface::connected`]).
///
/// `EQV0160` for a connection without a modport or to an interface this body does not have.
#[allow(clippy::too_many_arguments, reason = "one connection")]
fn iface_connections(
    bm: &BodyMap<'_>,
    info: &BodyInfo,
    port: &Node,
    (node, inst): (NodeId, &Node),
    fields: &[(String, Value)],
    conns: &mut [Option<ConnWork>],
    reads: &mut BTreeSet<NodeId>,
    writes: &mut BTreeSet<NodeId>,
) -> R<()> {
    let ast = bm.ctx.ast;
    let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    let Some(Value::Link(ml)) = field("modport") else {
        return Err(one(Diagnostic::new(
            EQV0160,
            format!(
                "the interface port `{}` names no modport{}",
                port.name,
                at(&bm.ctx.ast.files, inst)
            ),
        )));
    };
    let first = iface::first_instance(
        ast,
        port,
        field("iface").ok_or_else(|| malformed(inst, "connections"))?,
    )?;
    let modport = ast.node(find_modport(ast, first, ml)?).map_err(one)?;
    let place = bm.inst_place.get(&node).map_or(&[][..], Vec::as_slice);
    let slots = iface::connected(&bm.ctx, port, fields, place)?;
    // An instance inside an interface is a node of a body that other modules can use too, so
    // the path to it has to start at an instance of this module.
    let through = iface::path_instances(ast, port, fields)?;
    let here = |x: NodeId| {
        (!ast.ifaces.is_nested(x) || !through.is_empty())
            && through.iter().all(|t| bm.local_ifaces.contains_key(t))
    };
    let dims = iface::port_dims(port)?;
    let sizes: Vec<usize> = dims.iter().map(|d| d.len()).collect();
    for (at_place, slot) in iface::places(&sizes).iter().zip(slots) {
        let piece = iface_piece(port, &dims, at_place);
        for (_, mp) in members(ast, modport)? {
            let plain = format!("{piece}.{}", mp.name);
            let Some(&k) = info.by_plain.get(&plain) else {
                return Err(internal(format!(
                    "the instance connects `{plain}`, which the module lacks"
                )));
            };
            let symbol = match &slot {
                iface::Slot::Instance(x) if !here(*x) => None,
                iface::Slot::Instance(x) => {
                    let internal = ast.node(link_of(ast, mp, "internalSymbol")?).map_err(one)?;
                    bm.local_ifaces.get(x).and_then(|s| s.get(&internal.name))
                }
                iface::Slot::Port(p, pos) => bm
                    .iface_in
                    .get(&(*p, pos.clone()))
                    .and_then(|s| s.get(&mp.name)),
            };
            let Some(&symbol) = symbol else {
                return Err(one(Diagnostic::new(
                    EQV0160,
                    format!(
                        "the member `{}` of the interface port `{}` is connected to an interface \
                         that this module neither declares nor receives through an interface \
                         port{}",
                        mp.name,
                        port.name,
                        at(&bm.ctx.ast.files, inst)
                    ),
                )));
            };
            conns[k] = Some(match info.ports[k].dir {
                Dir::In => {
                    reads.insert(symbol);
                    ConnWork::InSym(symbol)
                }
                Dir::Out => {
                    writes.insert(symbol);
                    ConnWork::OutSym(symbol)
                }
            });
        }
    }
    Ok(())
}

fn qualified(path: &[sc_equiv_model::ir::NamePiece], name: &str) -> String {
    let mut out = String::new();
    for p in path {
        out.push_str(&p.to_string());
        out.push('.');
    }
    out.push_str(name);
    out
}

fn declare_port(bm: &mut BodyMap<'_>, m: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let dir = match m.get("direction") {
        Some(Value::Str(s)) => s.as_str(),
        _ => return Err(malformed(m, "direction")),
    };
    let path = [name_piece(&m.name, Vec::new())];
    // An input or output port whose type holds an unpacked struct is one port for each leaf, as
    // synthesis names them (`s.x`, `s.a[0].y`); another direction is refused below.
    let leaves = if matches!(dir, "In" | "Out") {
        array::struct_leaves(&mut bm.ctx, m, &path)?
    } else {
        None
    };
    let elems = match leaves {
        Some(l) => Some(l),
        None => array::elements(&mut bm.ctx, m, &path)?,
    };
    if let Some(elems) = elems {
        let dir = match dir {
            "In" => Dir::In,
            "Out" => Dir::Out,
            other => {
                return Err(one(Diagnostic::new(
                    EQV0133,
                    format!(
                        "the array port `{}` has the direction `{other}`; only input and output \
                         array ports are mapped",
                        m.name
                    ),
                )));
            }
        };
        let symbol = link_of(ast, m, "internalSymbol")?;
        let total = bm.ctx.type_of(m)?.width;
        let (start, count) = (bm.ports.len(), elems.len());
        for e in elems {
            bm.ports.push(PortRec {
                group: Some(Group {
                    start,
                    count,
                    lo: e.lo,
                    total,
                }),
                plain: m.name.clone(),
                name: e.name,
                dir,
                symbol,
                sig: SigId(0),
                width: e.width,
            });
        }
        return Ok(());
    }
    crate::check("ArgumentDirection", dir).map_err(one)?;
    let dir = match dir {
        "In" => Dir::In,
        "Out" => Dir::Out,
        "InOut" => {
            let symbol = link_of(ast, m, "internalSymbol")?;
            let width = bm.ctx.type_of(m)?.width;
            crate::map::wires::declare_port(&mut bm.ctx, symbol, &m.name, width);
            return Ok(());
        }
        _ => return Err(unsupported(m, "a port direction the mapping does not read")),
    };
    let symbol = link_of(ast, m, "internalSymbol")?;
    let width = bm.ctx.type_of(m)?.width;
    let name = bm.ctx.decl_name(m, &[name_piece(&m.name, Vec::new())])?;
    bm.ports.push(PortRec {
        group: None,
        plain: m.name.clone(),
        name,
        dir,
        symbol,
        sig: SigId(0),
        width,
    });
    Ok(())
}

fn declare_signal(
    bm: &mut BodyMap<'_>,
    id: NodeId,
    m: &Node,
    path: &[sc_equiv_model::ir::NamePiece],
) -> R<()> {
    declare_signal_as(bm, id, id, m, path)
}

/// As [`declare_signal`], for the symbol `id` under the key `key`. They differ for the signals
/// of an interface instance that shares its body with an earlier one; such a signal has no
/// initial value (`EQV0163`).
fn declare_signal_as(
    bm: &mut BodyMap<'_>,
    id: NodeId,
    key: NodeId,
    m: &Node,
    path: &[sc_equiv_model::ir::NamePiece],
) -> R<()> {
    let ast = bm.ctx.ast;
    let aliased = key != id;
    let id = key;
    if aliased
        && (matches!(m.get("initializer"), Some(Value::Node(_)))
            || init::has_member_defaults(&bm.ctx, m))
    {
        return Err(one(Diagnostic::new(
            EQV0163,
            format!(
                "`{}` has an initial value and its interface is instantiated again with the \
                 same parameters{}",
                m.name,
                at(&bm.ctx.ast.files, m)
            ),
        )));
    }
    let net = m.kind == "Net";
    if net {
        check_net(ast, m)?;
    }
    let ty = bm.ctx.type_of(m)?;
    let width = ty.width;
    if net {
        init::note_delay(&mut bm.ctx, m);
    }
    let sig = bm.ctx.new_sig(width)?;
    let mut full = path.to_vec();
    full.push(name_piece(&m.name, Vec::new()));
    let name = bm.ctx.decl_name(m, &full)?;
    if let Some(s) = bm.ctx.module.sigs.get_mut(sig.index()) {
        s.name = Some(name);
    }
    bm.ctx.symbols.insert(id, sig);
    bm.syms.insert(
        id,
        Sym {
            name: qualified(path, &m.name),
            net,
            four_state: ty.four_state,
            input: false,
            sig,
            width,
            pieces: BTreeMap::new(),
            multi: Vec::new(),
            joined: false,
            merged: BTreeMap::new(),
            init: None,
        },
    );
    let initial = matches!(m.get("initializer"), Some(Value::Node(_)));
    if let (true, Some(Value::Node(init_id))) = (net, m.get("initializer")) {
        if tristate::has_strength(m)? {
            bm.with_strength
                .insert(id, crate::ast::place(&ast.files, m));
        }
        bm.raw.push((Raw::NetInit(id, *init_id), String::new()));
    } else if !net
        && (initial || init::has_member_defaults(&bm.ctx, m))
        && !matches!(m.get("lifetime"), Some(Value::Str(l)) if l == "Automatic")
    {
        // An automatic variable is initialised each time its block runs, which is an
        // assignment of the statements (the loop rules map a `for` variable that way).
        bm.raw.push((Raw::VarInit(id), String::new()));
    }
    Ok(())
}

// ---- the mapping of a body ----

/// What an item of a body does.
enum Work {
    /// `lhs = rhs`; `cont` for a continuous assignment, `None` for a net declaration
    /// assignment.
    Assign {
        rhs: NodeId,
        lhs: Vec<LvPart>,
        /// What a streaming concatenation on the left side does to the value.
        wiring: Option<Wiring>,
        cont: Option<ContSrc>,
    },
    /// A combinational, clocked or latch block.
    Proc(NodeId),
    /// An instance with its connections in the port order of the callee.
    Inst {
        node: NodeId,
        name: String,
        callee: usize,
        conns: Vec<ConnWork>,
        /// The connections of the `inout` ports of the callee: the port name and the
        /// expression. They are wires, no connections of the model instance.
        inouts: Vec<(String, NodeId)>,
    },
}

#[derive(Clone)]
enum ConnWork {
    /// An input: the connected expression, if any.
    In(Option<NodeId>),
    /// An output: the `Assignment` node and the parts it drives, if connected.
    Out(Option<(NodeId, Vec<LvPart>, Option<Wiring>)>),
    /// An input of an interface port: the symbol of this body it reads.
    InSym(NodeId),
    /// An output of an interface port: the symbol of this body it drives.
    OutSym(NodeId),
}

struct Item {
    work: Work,
    reads: BTreeSet<NodeId>,
    writes: BTreeSet<NodeId>,
}

#[allow(clippy::too_many_lines, reason = "one case for each kind of item")]
fn build_item(bm: &mut BodyMap<'_>, infos: &[BodyInfo], raw: &(Raw, String)) -> R<Option<Item>> {
    let ast = bm.ctx.ast;
    match raw.0 {
        Raw::Assign(aid) => {
            let a = ast.node(aid).map_err(one)?;
            if matches!(a.get("isNonBlocking"), Some(Value::Bool(true))) {
                return Err(unsupported(a, "a nonblocking continuous assignment"));
            }
            let left = ast
                .child(a, "left")
                .map_err(one)?
                .ok_or_else(|| malformed(a, "left"))?;
            let Some(Value::Node(rhs_id)) = a.get("right") else {
                return Err(malformed(a, "right"));
            };
            let rhs = ast.node(*rhs_id).map_err(one)?;
            let (lhs, wiring) = stream::assigned_parts(&mut bm.ctx, left)?;
            let mut reads = BTreeSet::new();
            reads_of(ast, rhs, &mut reads);
            let writes = lhs.iter().map(|p| p.symbol).collect();
            Ok(Some(Item {
                work: Work::Assign {
                    rhs: *rhs_id,
                    lhs,
                    wiring,
                    cont: Some(ContSrc {
                        node: aid,
                        scope: raw.1.clone(),
                    }),
                },
                reads,
                writes,
            }))
        }
        Raw::NetInit(net, init_id) => {
            let rhs = ast.node(init_id).map_err(one)?;
            let width = bm.syms.get(&net).map_or(0, |s| s.width);
            let mut reads = BTreeSet::new();
            reads_of(ast, rhs, &mut reads);
            Ok(Some(Item {
                work: Work::Assign {
                    rhs: init_id,
                    lhs: vec![LvPart {
                        symbol: net,
                        lo: 0,
                        width,
                    }],
                    wiring: None,
                    cont: None,
                },
                reads,
                writes: BTreeSet::from([net]),
            }))
        }
        Raw::Inst(node, callee) => {
            let inst = ast.node(node).map_err(one)?;
            let info = &infos[callee];
            let mut conns: Vec<Option<ConnWork>> = (0..info.ports.len()).map(|_| None).collect();
            let mut reads = BTreeSet::new();
            let mut writes = BTreeSet::new();
            let mut inouts: Vec<(String, NodeId)> = Vec::new();
            let list = match inst.get("connections") {
                None | Some(Value::Null) => None,
                Some(Value::List(list)) => Some(list),
                Some(_) => return Err(malformed(inst, "connections")),
            };
            if let Some(list) = list {
                for c in list {
                    let Value::Obj(fields) = c else {
                        return Err(malformed(inst, "connections"));
                    };
                    let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
                    let Some(Value::Node(pid)) = field("port") else {
                        return Err(malformed(inst, "connections"));
                    };
                    let port = ast.node(*pid).map_err(one)?;
                    if matches!(field("ifaceInstance"), Some(Value::Link(_))) {
                        iface_connections(
                            bm,
                            info,
                            port,
                            (node, inst),
                            fields,
                            &mut conns,
                            &mut reads,
                            &mut writes,
                        )?;
                        continue;
                    }
                    if matches!(port.get("direction"), Some(Value::Str(d)) if d == "InOut") {
                        if let Some(Value::Node(e)) = field("expr") {
                            inouts.push((port.name.clone(), *e));
                        }
                        continue;
                    }
                    let Some(&k) = info.by_plain.get(&port.name) else {
                        return Err(internal(format!(
                            "the instance connects `{}`, which the module lacks",
                            port.name
                        )));
                    };
                    let expr = match field("expr") {
                        Some(Value::Node(e)) => Some(*e),
                        None | Some(Value::Null) => None,
                        Some(_) => return Err(malformed(inst, "connections")),
                    };
                    conns[k] = Some(match info.ports[k].dir {
                        Dir::In => {
                            if let Some(e) = expr {
                                reads_of(ast, ast.node(e).map_err(one)?, &mut reads);
                            }
                            ConnWork::In(expr)
                        }
                        Dir::Out => ConnWork::Out(match expr {
                            None => None,
                            Some(e) => {
                                let a = ast.node(e).map_err(one)?;
                                let left = ast
                                    .child(a, "left")
                                    .map_err(one)?
                                    .ok_or_else(|| malformed(a, "left"))?;
                                let (parts, wiring) = stream::assigned_parts(&mut bm.ctx, left)?;
                                writes.extend(parts.iter().map(|p| p.symbol));
                                Some((e, parts, wiring))
                            }
                        }),
                    });
                }
            }
            // The connection of an array port is the connection of each of its element ports.
            for k in 0..conns.len() {
                if let Some(g) = info.ports[k].group
                    && g.start == k
                    && let Some(w) = conns[k].clone()
                {
                    for slot in &mut conns[k + 1..k + g.count] {
                        *slot = Some(w.clone());
                    }
                }
            }
            let conns = conns
                .into_iter()
                .zip(&info.ports)
                .map(|(c, p)| {
                    c.unwrap_or(match p.dir {
                        Dir::In => ConnWork::In(None),
                        Dir::Out => ConnWork::Out(None),
                    })
                })
                .collect();
            Ok(Some(Item {
                work: Work::Inst {
                    node,
                    name: raw.1.clone(),
                    callee,
                    conns,
                    inouts,
                },
                reads,
                writes,
            }))
        }
        Raw::Proc(_) | Raw::Sub(_) | Raw::Cell(_) | Raw::BlackBox(..) | Raw::VarInit(_) => Ok(None),
    }
}

/// The value of the input port `port` of an instance that connects nothing to it. A net floats
/// (6.5, 6.6.1), and one of a two-state type has no z (6.11.2), so it is x without the missing drive. A
/// variable has the default initial value of its type (23.3.3.2; Table 6-7), which for an
/// unpacked struct holds the initial values of its members (7.2.2).
fn unconnected(bm: &mut BodyMap<'_>, port: &PortRec) -> R<SigId> {
    // A member of an interface port has no symbol of its own; it is a net.
    let ast = bm.ctx.ast;
    let symbol = ast.node(port.symbol).ok();
    let four_state = match symbol {
        Some(n) => bm.ctx.type_of(n)?.four_state,
        None => true,
    };
    if let Some(var) = symbol.filter(|n| n.kind == "Variable") {
        let ty = bm.ctx.resolved_type(var, "type")?;
        let kind = &ast.node(ty).map_err(one)?.kind;
        if matches!(
            kind.as_str(),
            "UnpackedStructType" | "FixedSizeUnpackedArrayType"
        ) {
            let whole = super::init::type_default(&mut bm.ctx, ty)?;
            // The port is one leaf of the value.
            let lo = port.group.map_or(0, |g| g.lo) as usize;
            let Some(leaf) = whole.bits().get(lo..lo + port.width as usize) else {
                return Err(invariant(var, "a leaf of the port lies outside its type"));
            };
            return bm.ctx.constant(Bits4::new(leaf.to_vec()));
        }
        let site = crate::map::expr::ZeroSite::Undriven;
        let bit = crate::map::expr::start_bit(bm.ctx.rules, four_state, site);
        return bm.ctx.constant(Bits4::repeat(bit, port.width));
    }
    let net = bm.floating(port.width)?;
    if four_state {
        return Ok(net);
    }
    let zeros = bm.ctx.constant(Bits4::repeat(Bit4::Zero, port.width))?;
    bm.ctx.emit(Op::Or, &[net, zeros], port.width)
}

#[allow(clippy::too_many_lines, reason = "one case for each kind of item")]
fn exec_item(bm: &mut BodyMap<'_>, infos: &mut [BodyInfo], item: &Item) -> R<()> {
    let ast = bm.ctx.ast;
    match &item.work {
        Work::Proc(id) => {
            let n = ast.node(*id).map_err(one)?;
            tristate::refuse_procedural_z(&mut bm.ctx, n)?;
            match n.get("procedureKind") {
                Some(Value::Str(k))
                    if k == "AlwaysComb"
                        || k == "AlwaysLatch"
                        || proc_comb::is_star_block(ast, n) =>
                {
                    proc_comb::map_block(bm, n).map_err(|d| crate::ast::place_unplaced(n, d))
                }
                Some(Value::Str(k)) if k == "Always" || k == "AlwaysFF" => {
                    proc_ff::map_block(bm, n).map_err(|d| crate::ast::place_unplaced(n, d))
                }
                _ => Err(malformed(n, "procedureKind")),
            }
        }
        Work::Assign {
            rhs,
            lhs,
            wiring,
            cont,
        } => {
            let rhs_node = ast.node(*rhs).map_err(one)?;
            let (mut s, tri) = tristate::map_value(&mut bm.ctx, rhs_node)?;
            if let Some(w) = wiring {
                if tri {
                    return Err(stream::refuse(
                        rhs_node,
                        "a value with a z bit is assigned to it",
                    ));
                }
                s = w.apply(&mut bm.ctx, rhs_node, s)?;
            }
            // The strength belongs to the assignment, or to the net of a declaration.
            let source = cont
                .as_ref()
                .map(|c| c.node)
                .or(lhs.first().map(|p| p.symbol));
            if let Some(at) = source.and_then(|n| bm.with_strength.get(&n)).cloned() {
                for p in lhs {
                    bm.strengths.entry(p.symbol).or_default().push((
                        p.lo,
                        p.lo + p.width,
                        tri,
                        at.clone(),
                    ));
                }
            }
            let cont = match cont {
                Some(c) => {
                    let k = u32::try_from(bm.conts.len())
                        .map_err(|_| internal("more than 2^32 continuous assignments".into()))?;
                    bm.conts.push((c.node, c.scope.clone()));
                    Some(k)
                }
                None => None,
            };
            bm.drive_parts(s, lhs, rhs_node, tri, cont)
        }
        Work::Inst {
            node,
            name,
            callee,
            conns,
            inouts,
        } => {
            let inst = ast.node(*node).map_err(one)?;
            let info = &mut infos[*callee];
            let mut out = Vec::with_capacity(conns.len());
            // The signals of the element ports of an array port, made at its first element.
            let mut made: BTreeMap<usize, SigId> = BTreeMap::new();
            for (k, c) in conns.iter().enumerate() {
                let port = &info.ports[k];
                let (start, total) = port.group.map_or((k, port.width), |g| (g.start, g.total));
                let sig = if let Some(s) = made.remove(&k) {
                    s
                } else {
                    match c {
                        ConnWork::In(Some(e)) => {
                            let en = ast.node(*e).map_err(one)?;
                            let (s, _) = tristate::map_value(&mut bm.ctx, en)?;
                            if bm.ctx.width(s) != total {
                                return Err(invariant(
                                    en,
                                    &format!(
                                        "the connection has {} bits, the port `{}` has {}",
                                        bm.ctx.width(s),
                                        port.plain,
                                        total
                                    ),
                                ));
                            }
                            info.defined_in[start] &= bm.ctx.is_defined(s);
                            if let Some(g) = port.group {
                                for i in 0..g.count {
                                    let el = &info.ports[start + i];
                                    let lo = el.group.map_or(0, |x| x.lo);
                                    let piece = bm.ctx.emit(
                                        Op::Slice {
                                            lo,
                                            width: el.width,
                                        },
                                        &[s],
                                        el.width,
                                    )?;
                                    made.insert(start + i, piece);
                                }
                                made.remove(&k).unwrap_or(s)
                            } else {
                                s
                            }
                        }
                        ConnWork::InSym(symbol) => {
                            let Some(s) = bm.signal(*symbol) else {
                                return Err(invariant(
                                    inst,
                                    "an interface connection names a symbol that is not a \
                                     signal of the body",
                                ));
                            };
                            if bm.ctx.width(s) != port.width {
                                return Err(invariant(
                                    inst,
                                    &format!(
                                        "the interface signal has {} bits, the port `{}` has {}",
                                        bm.ctx.width(s),
                                        port.plain,
                                        port.width
                                    ),
                                ));
                            }
                            info.defined_in[start] &= bm.ctx.is_defined(s);
                            s
                        }
                        ConnWork::OutSym(symbol) => {
                            let s = bm.ctx.new_sig(port.width)?;
                            let whole = LvPart {
                                symbol: *symbol,
                                lo: 0,
                                width: port.width,
                            };
                            bm.drive_parts(s, &[whole], inst, false, None)?;
                            s
                        }
                        ConnWork::In(None) => {
                            let s = unconnected(bm, port)?;
                            info.defined_in[start] &= bm.ctx.is_defined(s);
                            s
                        }
                        ConnWork::Out(connection) => {
                            let (s, full) = if let Some(g) = port.group {
                                let mut elems = Vec::with_capacity(g.count);
                                for i in 0..g.count {
                                    elems.push(bm.ctx.new_sig(info.ports[start + i].width)?);
                                }
                                let full = bm.ctx.emit(Op::Concat, &elems, g.total)?;
                                for (i, e) in elems.iter().enumerate().skip(1) {
                                    made.insert(start + i, *e);
                                }
                                (elems[0], full)
                            } else {
                                let s = bm.ctx.new_sig(port.width)?;
                                (s, s)
                            };
                            if let Some((aid, parts, wiring)) = connection {
                                let a = ast.node(*aid).map_err(one)?;
                                let Some(Value::Node(rid)) = a.get("right") else {
                                    return Err(malformed(a, "right"));
                                };
                                let right = ast.node(*rid).map_err(one)?;
                                bm.ctx.empty = Some(full);
                                let v = map_expr(&mut bm.ctx, right);
                                bm.ctx.empty = None;
                                let mut v = v?;
                                if let Some(w) = wiring {
                                    v = w.apply(&mut bm.ctx, right, v)?;
                                }
                                bm.drive_parts(v, parts, a, false, None)?;
                            }
                            s
                        }
                    }
                };
                if port.dir == Dir::In
                    && port.group.is_none()
                    && matches!(c, ConnWork::In(Some(_)))
                    && let Ok(pn) = ast.node(port.symbol)
                {
                    let facts = crate::map::facts::enum_port_facts(&mut bm.ctx, pn, name, sig);
                    bm.ctx.facts.extend(facts);
                }
                out.push(Conn {
                    port: port.name.to_string(),
                    dir: port.dir,
                    sig,
                });
            }
            let _ = inst;
            let id = u32::try_from(*callee).map_err(|_| unsupported(inst, "too many modules"))?;
            let at = bm.ctx.module.insts.len();
            bm.ctx.module.insts.push(Inst {
                name: sc_equiv_model::ir::gold_inst_name(name).map_err(one)?,
                target: InstTarget::Module(ModuleId(id)),
                conns: out,
            });
            for (pin, e) in inouts {
                let en = ast.node(*e).map_err(one)?;
                let what = format!("instance `{name}`, port `{pin}`");
                let parts = crate::map::wires::parts(&mut bm.ctx, en, &what, true)?;
                crate::map::wires::add(&mut bm.ctx, at, crate::map::wires::Role::Pin, pin, &parts);
            }
            Ok(())
        }
    }
}

/// Maps the items of one body in the order of their dependencies and joins the symbols.
#[allow(clippy::too_many_lines, reason = "one pass over the items of a body")]
fn map_body(
    bm: &mut BodyMap<'_>,
    infos: &mut [BodyInfo],
    me: usize,
    cells: Option<&CellLib>,
    rules: Rules,
    opts: MapOptions,
) -> R<()> {
    let ast = bm.ctx.ast;
    bm.ctx.rules = rules;
    bm.ctx.unroll_cap = opts.unroll_cap;
    for p in &infos[me].ports {
        if p.dir == Dir::In && infos[me].defined_in[infos[me].by_plain[&p.plain]] {
            bm.ctx.mark_defined(p.sig);
        }
    }
    // The signal of an input array port is the concatenation of its element ports.
    for (k, p) in infos[me].ports.iter().enumerate() {
        let Some(g) = p.group else { continue };
        if p.dir != Dir::In || g.start != k {
            continue;
        }
        let els = &infos[me].ports[k..k + g.count];
        let args: Vec<SigId> = els.iter().map(|e| e.sig).collect();
        let defined = infos[me].defined_in[k];
        let Some(sym) = bm.syms.get(&p.symbol) else {
            continue;
        };
        let out = sym.sig;
        bm.ctx.module.nodes.push(ModelNode {
            op: Op::Concat,
            args,
            out,
        });
        if defined {
            bm.ctx.mark_defined(out);
        }
    }
    let raws = std::mem::take(&mut bm.raw);
    // Mapping modules for the constructs that drive signals in ways of their own run first; the
    // items below see the pieces they registered. Procedural blocks are items: they are mapped
    // in the dependency order with the assignments and instances.
    let mut blocks = BTreeSet::new();
    for r in &raws {
        match r.0 {
            Raw::Proc(id) => {
                let n = ast.node(id).map_err(one)?;
                // The bodies of initial and final blocks and the assertions are ignored, so
                // they are never read.
                if init::is_ignored_block(n) {
                    init::map_block(bm, n);
                    continue;
                }
                if init::is_assertion_block(ast, n)? {
                    init::map_assertion_block(bm, n)?;
                    continue;
                }
                blocks.insert(id);
            }
            Raw::Sub(id) => {
                let n = ast.node(id).map_err(one)?;
                init::refuse_static_initialiser(ast, n)?;
                tristate::refuse_procedural_z(&mut bm.ctx, n)?;
                subprog::map_subroutine(bm, n)?;
            }
            Raw::Cell(id) => {
                cells::map_cell_inst(bm, ast.node(id).map_err(one)?, &r.1, cells)?;
            }
            Raw::BlackBox(id, entry) => {
                let inst = ast.node(id).map_err(one)?;
                let (lib, entry) = cells
                    .and_then(|l| Some((l, l.black_boxes().get(entry)?)))
                    .ok_or_else(|| internal("a black-box instance without its entry".to_owned()))?;
                cells::map_black_box_inst(bm, inst, &r.1, lib, entry)?;
            }
            Raw::VarInit(id) => init::map_variable_init(bm, id, ast.node(id).map_err(one)?)?,
            Raw::Assign(_) | Raw::NetInit(..) | Raw::Inst(..) => {}
        }
    }
    let mut items = Vec::new();
    for r in &raws {
        if let Raw::Proc(id) = r.0 {
            if blocks.contains(&id) {
                let n = ast.node(id).map_err(one)?;
                let (mut reads, mut writes) = (BTreeSet::new(), BTreeSet::new());
                reads_of(ast, n, &mut reads);
                writes_of(ast, n, &mut writes);
                items.push(Item {
                    work: Work::Proc(id),
                    reads,
                    writes,
                });
            }
        } else if let Some(item) = build_item(bm, infos, r)? {
            items.push(item);
        }
    }
    let written = items.iter().filter_map(|i| match i.work {
        Work::Proc(id) => Some((id, &i.writes)),
        _ => None,
    });
    let shared = proc_ff::shared_variables(ast, written).into_iter();
    bm.shared = shared.map(|s| (s, Vec::new())).collect();
    // Writers of each symbol, and for each item the symbols it waits for.
    let mut writers: BTreeMap<NodeId, u32> = BTreeMap::new();
    for it in &items {
        for w in &it.writes {
            *writers.entry(*w).or_insert(0) += 1;
        }
    }
    // A symbol that only cells and initial values drive is complete now: join it before the
    // items that read it, so that its definedness is known to them.
    let no_item_writer: Vec<NodeId> = bm
        .syms
        .keys()
        .copied()
        .filter(|s| !writers.contains_key(s))
        .collect();
    for s in no_item_writer {
        bm.join(s)?;
    }
    let mut waiting = vec![0u32; items.len()];
    let mut dependents: BTreeMap<NodeId, Vec<usize>> = BTreeMap::new();
    for (k, it) in items.iter().enumerate() {
        for r in &it.reads {
            if !it.writes.contains(r) && writers.contains_key(r) {
                waiting[k] += 1;
                dependents.entry(*r).or_default().push(k);
            }
        }
    }
    let mut ready: BinaryHeap<Reverse<usize>> = waiting
        .iter()
        .enumerate()
        .filter(|(_, w)| **w == 0)
        .map(|(k, _)| Reverse(k))
        .collect();
    let mut done = vec![false; items.len()];
    let mut cursor = 0usize;
    let mut finished = 0usize;
    while finished < items.len() {
        let k = if let Some(Reverse(k)) = ready.pop() {
            k
        } else {
            // A cycle of dependencies: continue in source order.
            while done[cursor] {
                cursor += 1;
            }
            cursor
        };
        if done[k] {
            continue;
        }
        done[k] = true;
        finished += 1;
        exec_item(bm, infos, &items[k])?;
        for w in &items[k].writes {
            let Some(count) = writers.get_mut(w) else {
                continue;
            };
            *count -= 1;
            if *count > 0 {
                continue;
            }
            bm.join(*w)?;
            for dep in dependents.remove(w).unwrap_or_default() {
                waiting[dep] = waiting[dep].saturating_sub(1);
                if waiting[dep] == 0 && !done[dep] {
                    ready.push(Reverse(dep));
                }
            }
        }
    }
    let rest: Vec<NodeId> = bm.syms.keys().copied().collect();
    for s in rest {
        bm.join(s)?;
    }
    bm.settle_latches(&infos[me].ports)?;
    bm.settle_deferred_inits(&infos[me].ports)?;
    // An output element port is a slice of the signal of its array.
    for p in &infos[me].ports {
        let Some(g) = p.group else { continue };
        if p.dir != Dir::Out {
            continue;
        }
        let Some(sym) = bm.syms.get(&p.symbol) else {
            continue;
        };
        bm.ctx.module.nodes.push(ModelNode {
            op: Op::Slice {
                lo: g.lo,
                width: p.width,
            },
            args: vec![sym.sig],
            out: p.sig,
        });
    }
    Ok(())
}

/// The map of [`crate::map::map`].
pub(crate) fn map_design(
    ast: &Ast,
    top: &str,
    cells: Option<&CellLib>,
    rules: Rules,
    opts: MapOptions,
) -> R<(Model, Vec<Diagnostic>, Facts)> {
    let locate = |d| crate::ast::locate(&ast.files, d);
    let mut cuts = BTreeMap::new();
    let map = |records, cuts: &BTreeMap<_, _>| {
        map_design_inner(ast, top, cells, rules, opts, (records, cuts)).map_err(locate)
    };
    let mut mapped = map(false, &cuts)?;
    // A design with nets that can be without a drive is mapped again with a record of its
    // conversions to two-state types: which nets these are shows only in the whole design. The
    // conversions of a net that nothing drives then end the missing drive, in a mapping of its own.
    let is_net = |n: &ModelNode| matches!(n.op, Op::Tristate { .. } | Op::Undriven);
    let nodes = |m: &Module| m.nodes.iter().any(is_net);
    if mapped.converts && mapped.model.modules.iter().any(nodes) {
        mapped = map(true, &cuts)?;
        if !mapped.cuts.is_empty() {
            cuts = std::mem::take(&mut mapped.cuts);
            mapped = map(true, &cuts)?;
            if !mapped.cuts.is_empty() {
                return Err(internal(
                    "the conversions of nets without a driver are not the same in two mappings"
                        .to_owned(),
                ));
            }
        }
    }
    Ok((mapped.model, mapped.notes, mapped.facts))
}

/// What one mapping of a design gives.
struct Mapped {
    model: Model,
    notes: Vec<Diagnostic>,
    facts: Facts,
    /// Whether a value that may be x was converted to a two-state type.
    converts: bool,
    /// The bits of the recorded conversions that carry a missing drive, by module.
    cuts: BTreeMap<u32, crate::map::floats::Cuts>,
}

/// The modules of a design: the mapped bodies, then the modules of the cells, which also get
/// their entry in `bodies` when the conversions are recorded.
fn join_modules(
    mapped: Vec<Option<Module>>,
    functions: Vec<Module>,
    records: bool,
    bodies: &mut BTreeMap<u32, crate::map::floats::Body>,
) -> Vec<Module> {
    let mut modules: Vec<Module> = mapped.into_iter().flatten().collect();
    if records {
        for (k, m) in (modules.len()..).zip(&functions) {
            let number = u32::try_from(k).unwrap_or(u32::MAX);
            bodies.insert(number, crate::map::floats::Body::new(m, &[]));
        }
    }
    modules.extend(functions);
    modules
}

/// For each body the number of bodies that instantiate it. Each list of children then names a body once.
fn parent_counts(infos: &mut [BodyInfo]) -> Vec<usize> {
    let mut parents = vec![0usize; infos.len()];
    for info in infos {
        info.children.sort_unstable();
        info.children.dedup();
        for c in &info.children {
            parents[*c] += 1;
        }
    }
    parents
}

fn map_design_inner(
    ast: &Ast,
    top: &str,
    cells: Option<&CellLib>,
    rules: Rules,
    opts: MapOptions,
    (records, cuts): (bool, &BTreeMap<u32, crate::map::floats::Cuts>),
) -> R<Mapped> {
    let (top_body, ifaces) = top_instance(ast, top)?;
    let mut d = Disc {
        ast,
        cells,
        by_body: BTreeMap::new(),
        bms: Vec::new(),
        infos: Vec::new(),
    };
    discover(&mut d, top_body, 0, ifaces)?;
    // Parents first: a body is mapped after every body that instantiates it, so the
    // definedness of its inputs is final.
    let n = d.bms.len();
    let mut parents = parent_counts(&mut d.infos);
    let mut ready: BinaryHeap<Reverse<usize>> =
        (0..n).filter(|i| parents[*i] == 0).map(Reverse).collect();
    let mut modules: Vec<Option<Module>> = (0..n).map(|_| None).collect();
    let mut facts = Facts {
        modules: vec![Vec::new(); n],
        ..Facts::default()
    };
    let mut counts = crate::map::facts::Resolved::default();
    let mut mapped = 0usize;
    let mut model_wires = BTreeMap::new();
    let mut notes = Vec::new();
    let mut converts = false;
    let mut bodies = BTreeMap::new();
    let mut loaded = BTreeMap::new();
    let no_cells = CellLib::default();
    let mut binder = Binder::new(cells.unwrap_or(&no_cells), n, EQV0149);
    while let Some(Reverse(i)) = ready.pop() {
        let Some(mut bm) = d.bms[i].take() else {
            continue;
        };
        let number = u32::try_from(i).unwrap_or(u32::MAX);
        bm.ctx.records = records;
        bm.ctx.cuts = cuts.get(&number).cloned().unwrap_or_default();
        map_body(&mut bm, &mut d.infos, i, cells, rules, opts)?;
        converts |= bm.ctx.conversions > 0;
        let converted = std::mem::take(&mut bm.ctx.converted);
        notes.append(&mut bm.ctx.notes);
        let raw = std::mem::take(&mut bm.ctx.facts);
        facts.walk_visits += bm.ctx.fact_walk_visits;
        let mut wires = crate::map::wires::finish(&mut bm.ctx);
        let mut module = bm.ctx.module;
        facts.modules[i] = crate::map::facts::resolve(&module, raw, &mut counts);
        module.ports = model_ports(&d.infos[i]);
        binder.bind(&mut module, &mut wires)?;
        if !wires.is_empty() {
            model_wires.insert(number, wires);
        }
        if records {
            let body = crate::map::floats::Body::new(&module, &converted);
            bodies.insert(number, body);
        }
        crate::map::compact::run(&mut module)?;
        modules[i] = Some(module);
        if !bm.loaded.is_empty() {
            loaded.insert(i, bm.loaded);
        }
        mapped += 1;
        for c in d.infos[i].children.clone() {
            parents[c] -= 1;
            if parents[c] == 0 {
                ready.push(Reverse(c));
            }
        }
    }
    if mapped != n {
        return Err(one(Diagnostic::new(
            EQV0144,
            "a module body instantiates itself",
        )));
    }
    let modules = join_modules(modules, binder.modules(), records, &mut bodies);
    // The bodies, not the modules of the cells: a cell with a clear and a preset has a value that varies.
    reset::check(&modules[..n], 0, &loaded, rules)?;
    let cuts = crate::map::floats::check(&bodies)?;
    #[cfg(feature = "mutation-controls")]
    let cuts = if rules.mutation() == Some(sc_equiv_model::rules::Mutation::ConversionKeepsDrive) {
        BTreeMap::new()
    } else {
        cuts
    };
    let model = Model {
        modules,
        top: ModuleId(0),
        wires: model_wires,
    };
    Ok(Mapped {
        model,
        notes,
        facts: Facts {
            unresolved: counts.unresolved,
            positions_dropped: counts.positions_dropped,
            ..facts
        },
        converts,
        cuts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::EQV0143;

    #[test]
    fn a_driver_after_the_join_is_an_internal_error() {
        let (ast, _) = crate::json::read(include_bytes!("../../tests/ast/hier_partial.json"))
            .expect("fixture");
        let mut bm = BodyMap::new(&ast, "t");
        let sig = bm.ctx.new_sig(2).unwrap();
        let id = NodeId(0);
        bm.syms.insert(
            id,
            Sym {
                name: "s".to_owned(),
                net: false,
                four_state: true,
                input: false,
                sig,
                width: 2,
                pieces: BTreeMap::new(),
                multi: Vec::new(),
                joined: false,
                merged: BTreeMap::new(),
                init: None,
            },
        );
        bm.join(id).unwrap();
        let piece = bm.ctx.new_sig(1).unwrap();
        let d = bm.drive(id, 0, 1, piece).unwrap_err();
        assert_eq!(*d[0].code(), EQV0143);
        assert!(d[0].message.contains("joined"), "{}", d[0].message);
        let d = bm.drive(NodeId(1), 0, 1, piece).unwrap_err();
        assert_eq!(*d[0].code(), EQV0143);
        assert!(d[0].message.contains("not a signal"), "{}", d[0].message);
    }
}
