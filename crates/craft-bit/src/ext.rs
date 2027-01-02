//! The checkpoint sections of the Bit IR.
//!
//! The extension is named `bit`. Every section is a column of one table; the loader checks
//! every code, range and reference and never the semantic rules (that is the verifier), and
//! it does not allocate by a count read from the file.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef, Role};

use crate::Lit;
use crate::ids::{MAX_NODES, NONE};
use crate::ir::{
    BitIr, CellTable, InstTable, ModTable, NodeTable, PortTable, ScopeTable, SeqTable, TriTable,
};
use crate::kind::{BitPortDir, CellKind, NodeKind};
use crate::wires::{
    MEMBER_CELL_PIN, MEMBER_DRIVE, MEMBER_INST_PIN, MEMBER_LOAD, MEMBER_PORT, WireTable,
};

/// One role of an arithmetic region as stored: module, region, role, literal.
type ArithRow = (u32, u32, Role, u32);

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The extension definition of the Bit IR.
pub static BIT: ExtensionDef = ExtensionDef {
    name: "bit",
    about: "The Bit IR: an XAG with complemented edges, sequential elements, multi-output \
            cell nodes, instances and ports.",
    sections: &[
        sd(
            "bit.arith.lit",
            ElemKind::U32,
            "The boundary literal of each signal of the arithmetic regions, in module, region and role order.",
        ),
        sd(
            "bit.arith.module",
            ElemKind::U32,
            "The module of each boundary signal of the arithmetic regions.",
        ),
        sd(
            "bit.arith.region",
            ElemKind::U32,
            "The datapath region of each boundary signal of the arithmetic regions.",
        ),
        sd(
            "bit.arith.role_addend",
            ElemKind::U32,
            "The addend of the role of each boundary signal of a counter tree; 0 for the other roles.",
        ),
        sd(
            "bit.arith.role_index",
            ElemKind::U32,
            "The bit index of the role of each boundary signal: 0 for the carry-in and the carry-out.",
        ),
        sd(
            "bit.arith.role_tag",
            ElemKind::U32,
            "The role of each boundary signal: 0 operand a, 1 operand b, 2 carry-in, 3 sum, 4 carry-out, 5 operand or factor a and 6 factor b of an addend of a counter tree.",
        ),
        sd(
            "bit.cell_pins.lit",
            ElemKind::U32,
            "The input literals of all cells; each cell owns a range.",
        ),
        sd(
            "bit.cell_pins.master_pin",
            ElemKind::U32,
            "The pin index in the master of each input, then of each output, of every fixed cell, in cell order; each value is below 65536.",
        ),
        sd(
            "bit.cells.alive",
            ElemKind::U8,
            "Tells live cells from removed ones.",
        ),
        sd(
            "bit.cells.dp_region",
            ElemKind::U32,
            "The datapath region of each cell, or 4294967295 for none.",
        ),
        sd(
            "bit.cells.kind",
            ElemKind::U8,
            "The cell kind: 1 full adder, 2 half adder, 3 4:2 compressor, 4 fixed library cell.",
        ),
        sd(
            "bit.cells.libcell",
            ElemKind::U32,
            "The library cell each cell is bound to.",
        ),
        sd(
            "bit.cells.module",
            ElemKind::U32,
            "The module of each cell.",
        ),
        sd(
            "bit.cells.n_out",
            ElemKind::U32,
            "The number of output pins of each cell.",
        ),
        sd(
            "bit.cells.name",
            ElemKind::U32,
            "The name of each cell as a string ID: the instance name of a fixed cell, empty for another kind.",
        ),
        sd(
            "bit.cells.origin",
            ElemKind::U32,
            "The scope each cell comes from, below the scope count of its module; its output nodes have the same origin.",
        ),
        sd(
            "bit.cells.pins",
            ElemKind::U32x2,
            "The start and count of each cell's inputs in the cell pin literals.",
        ),
        sd(
            "bit.inst_pins.lit",
            ElemKind::U32,
            "The input literals of all instances; each instance owns a range.",
        ),
        sd(
            "bit.insts.alive",
            ElemKind::U8,
            "Tells live instances from removed ones.",
        ),
        sd(
            "bit.insts.callee",
            ElemKind::U32,
            "The module each instance instantiates.",
        ),
        sd(
            "bit.insts.module",
            ElemKind::U32,
            "The module that holds each instance.",
        ),
        sd(
            "bit.insts.name",
            ElemKind::U32,
            "The name of each instance, as a string ID.",
        ),
        sd(
            "bit.insts.origin",
            ElemKind::U32,
            "The scope each instance comes from, below the scope count of its module; its output nodes have the same origin.",
        ),
        sd(
            "bit.insts.pins",
            ElemKind::U32x2,
            "The start and count of each instance's inputs in the instance pin literals.",
        ),
        sd(
            "bit.modules.alive",
            ElemKind::U8,
            "Tells live modules from removed ones.",
        ),
        sd(
            "bit.modules.name",
            ElemKind::U32,
            "The name of each module, as a string ID.",
        ),
        sd(
            "bit.modules.scopes",
            ElemKind::U32,
            "The number of scopes the origins of each module index: at least 1, scope 0 is the module itself.",
        ),
        sd(
            "bit.nodes.alive",
            ElemKind::U8,
            "Tells live nodes from removed ones.",
        ),
        sd(
            "bit.nodes.dp_region",
            ElemKind::U32,
            "The datapath region of each node, or 4294967295 for none.",
        ),
        sd(
            "bit.nodes.fanin",
            ElemKind::U32x2,
            "Two literals for and and xor; port for input; element for sequential nodes; cell and pin for cell outputs; instance and index for instance outputs.",
        ),
        sd(
            "bit.nodes.kind",
            ElemKind::U8,
            "The node kind: 0 const0, 1 input, 2 and, 3 xor, 4 dff, 5 latch, 6 clock_gate, 7 cell_out, 8 inst_out.",
        ),
        sd(
            "bit.nodes.module",
            ElemKind::U32,
            "The module of each node, or 4294967295 for node 0.",
        ),
        sd(
            "bit.nodes.origin",
            ElemKind::U32,
            "The scope each node comes from, below the scope count of its module. An output of a cell or instance stores 0 and has the origin of its row.",
        ),
        sd(
            "bit.pin_cells.bit",
            ElemKind::U32,
            "The bit of the port of each boundary pin cell.",
        ),
        sd(
            "bit.pin_cells.module",
            ElemKind::U32,
            "The module of each boundary pin cell, the first part of the key of the row.",
        ),
        sd(
            "bit.pin_cells.name",
            ElemKind::U32,
            "The name of each boundary pin cell as a string ID, the second part of the key of the row; the rows ascend strictly by module and name.",
        ),
        sd(
            "bit.pin_cells.output",
            ElemKind::U32,
            "1 when the port of the boundary pin cell is an output of its scope, 0 for an input.",
        ),
        sd(
            "bit.pin_cells.port",
            ElemKind::U32,
            "The name of the port of each boundary pin cell as a string ID.",
        ),
        sd(
            "bit.pin_cells.scalar",
            ElemKind::U32,
            "1 when the port of the boundary pin cell is a scalar (its cell name has no bit), 0 for a bit of a vector port.",
        ),
        sd(
            "bit.pin_cells.scope",
            ElemKind::U32,
            "The scope whose port bit each boundary pin cell holds.",
        ),
        sd(
            "bit.ports.bit",
            ElemKind::U32,
            "The bit index of each port.",
        ),
        sd(
            "bit.ports.dir",
            ElemKind::U8,
            "The direction of each port: 0 in, 1 out, 2 tri_out, 3 inout.",
        ),
        sd(
            "bit.ports.driver",
            ElemKind::U32,
            "An input's node literal, an output's driving literal, a tri-state port's node ID or 4294967295 for an inout port.",
        ),
        sd(
            "bit.ports.module",
            ElemKind::U32,
            "The module of each port.",
        ),
        sd(
            "bit.ports.name",
            ElemKind::U32,
            "The name of each port, as a string ID.",
        ),
        sd(
            "bit.ports.vector",
            ElemKind::U8,
            "1 for a port of one bit that the RTL declares with a range, such as `logic [0:0] q`, and 0 otherwise.",
        ),
        sd(
            "bit.scopes.inst_module",
            ElemKind::U32,
            "The name of the module each scope was an instance of, as a string ID, or 4294967295 when it is not known.",
        ),
        sd(
            "bit.scopes.module",
            ElemKind::U32,
            "The module of each row of the scope trees; the rows of one module follow each other in scope order.",
        ),
        sd(
            "bit.scopes.name",
            ElemKind::U32,
            "The instance name of each scope in its parent, as a string ID.",
        ),
        sd(
            "bit.scopes.parent",
            ElemKind::U32,
            "The parent scope, in the same module, of each scope, or 4294967295 for scope 0; a parent is a smaller scope.",
        ),
        sd(
            "bit.seq.async",
            ElemKind::U32,
            "The asynchronous control literal of each element, or 4294967295 for none.",
        ),
        sd(
            "bit.seq.ctrl",
            ElemKind::U32x2,
            "Clock and enable of a flop or clock gate; enable and none for a latch.",
        ),
        sd(
            "bit.seq.data",
            ElemKind::U32,
            "The data literal of each element, or the test enable of a clock gate.",
        ),
        sd(
            "bit.seq.flags",
            ElemKind::U8,
            "Bit 0: the asynchronous control sets. Bit 1: the synchronous control sets. Bit 2: the RTL keeps the element (`(* keep *)`).",
        ),
        sd(
            "bit.seq.kind",
            ElemKind::U8,
            "The node kind of each element: 4 dff, 5 latch, 6 clock_gate.",
        ),
        sd(
            "bit.seq.name",
            ElemKind::U32,
            "The name of each element, as a string ID.",
        ),
        sd(
            "bit.seq.node",
            ElemKind::U32,
            "The output node of each element.",
        ),
        sd(
            "bit.seq.sync",
            ElemKind::U32,
            "The synchronous control literal of each element, or 4294967295 for none.",
        ),
        sd(
            "bit.strings.bytes",
            ElemKind::U8,
            "The text of all strings.",
        ),
        sd(
            "bit.strings.offsets",
            ElemKind::U64,
            "The running byte offsets of the strings.",
        ),
        sd(
            "bit.tri.alive",
            ElemKind::U8,
            "Tells live tri-state port nodes from removed ones.",
        ),
        sd(
            "bit.tri.cell",
            ElemKind::U32,
            "The library cell each tri-state port node is bound to.",
        ),
        sd(
            "bit.tri.data",
            ElemKind::U32,
            "The data literal of each tri-state port node.",
        ),
        sd(
            "bit.tri.en",
            ElemKind::U32,
            "The enable literal of each tri-state port node.",
        ),
        sd(
            "bit.tri.module",
            ElemKind::U32,
            "The module of each tri-state port node.",
        ),
        sd(
            "bit.wires.a",
            ElemKind::U32,
            "Per wire member: the inout port, cell, instance or node.",
        ),
        sd(
            "bit.wires.b",
            ElemKind::U32,
            "Per wire member: the master pin of a cell pin, the inout port of the callee of an instance pin, the input of a load; 0 for the others.",
        ),
        sd(
            "bit.wires.kind",
            ElemKind::U8,
            "Per wire member: 0 inout port bit, 1 inout pin of a cell, 2 inout pin of an instance, 3 driver output, 4 load.",
        ),
        sd(
            "bit.wires.members",
            ElemKind::U32x2,
            "The start and count of the members of each wire in the member rows.",
        ),
        sd(
            "bit.wires.module",
            ElemKind::U32,
            "The module of each wire.",
        ),
        sd(
            "bit.wires.name",
            ElemKind::U32,
            "The name of each wire, as a string ID.",
        ),
    ],
    load: load_bit,
};

/// Whether `n` nodes (node 0 included) are allowed. The builder and the loader share the
/// limit [`MAX_NODES`], so [`NONE`] is never a real literal.
pub(crate) fn node_count_ok(n: u32) -> bool {
    (1..=MAX_NODES).contains(&n)
}

fn alive(r: &ExtReader<'_>, name: &str) -> Result<Column<bool>, CheckpointError> {
    r.column(name, |v: u8| match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    })
}

fn words(r: &ExtReader<'_>, name: &str) -> Result<Column<u32>, CheckpointError> {
    r.column(name, Some::<u32>)
}

fn pairs(r: &ExtReader<'_>, name: &str) -> Result<Column<[u32; 2]>, CheckpointError> {
    r.column(name, Some::<[u32; 2]>)
}

/// Every value of `c` is below `limit`, and not [`NONE`] unless `none` is true.
fn below(c: &Column<u32>, limit: u32, none: bool) -> bool {
    c.iter().all(|&v| v < limit || (none && v == NONE))
}

/// Every pair `[start, count]` fits in a pool of `pool` rows.
fn ranges_fit(c: &Column<[u32; 2]>, pool: u32) -> bool {
    c.iter()
        .all(|&[s, n]| u64::from(s) + u64::from(n) <= u64::from(pool))
}

#[allow(clippy::too_many_lines, reason = "one check per column of the format")]
fn load_bit(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let modules = ModTable {
        alive: alive(r, "bit.modules.alive")?,
        name: words(r, "bit.modules.name")?,
        scopes: words(r, "bit.modules.scopes")?,
    };
    let nodes = NodeTable {
        alive: alive(r, "bit.nodes.alive")?,
        fanin: pairs(r, "bit.nodes.fanin")?,
        kind: r.column("bit.nodes.kind", NodeKind::from_code)?,
        module: words(r, "bit.nodes.module")?,
        dp_region: r.dp_region_tags("bit.nodes.dp_region")?,
        origin: words(r, "bit.nodes.origin")?,
    };
    let ports = PortTable {
        bit: words(r, "bit.ports.bit")?,
        dir: r.column("bit.ports.dir", BitPortDir::from_code)?,
        driver: words(r, "bit.ports.driver")?,
        module: words(r, "bit.ports.module")?,
        name: words(r, "bit.ports.name")?,
        vector: r.column("bit.ports.vector", |v: u8| (v <= 1).then_some(v))?,
    };
    let seqs = SeqTable {
        async_: words(r, "bit.seq.async")?,
        ctrl: pairs(r, "bit.seq.ctrl")?,
        data: words(r, "bit.seq.data")?,
        flags: r.column("bit.seq.flags", |v: u8| (v <= 7).then_some(v))?,
        kind: r.column("bit.seq.kind", |v: u8| {
            NodeKind::from_code(v).filter(|k| k.is_seq())
        })?,
        name: words(r, "bit.seq.name")?,
        node: words(r, "bit.seq.node")?,
        sync: words(r, "bit.seq.sync")?,
    };
    let mut cells = CellTable {
        alive: alive(r, "bit.cells.alive")?,
        kind: r.column("bit.cells.kind", CellKind::from_code)?,
        libcell: words(r, "bit.cells.libcell")?,
        module: words(r, "bit.cells.module")?,
        n_out: words(r, "bit.cells.n_out")?,
        name: words(r, "bit.cells.name")?,
        pins: pairs(r, "bit.cells.pins")?,
        dp_region: r.dp_region_tags("bit.cells.dp_region")?,
        origin: words(r, "bit.cells.origin")?,
        pin_lit: words(r, "bit.cell_pins.lit")?,
        master_pin: r.column("bit.cell_pins.master_pin", |v: u32| u16::try_from(v).ok())?,
        master_start: Column::new(),
    };
    let insts = InstTable {
        alive: alive(r, "bit.insts.alive")?,
        callee: words(r, "bit.insts.callee")?,
        module: words(r, "bit.insts.module")?,
        name: words(r, "bit.insts.name")?,
        pins: pairs(r, "bit.insts.pins")?,
        pin_lit: words(r, "bit.inst_pins.lit")?,
        origin: words(r, "bit.insts.origin")?,
    };
    let tris = TriTable {
        alive: alive(r, "bit.tri.alive")?,
        cell: words(r, "bit.tri.cell")?,
        data: words(r, "bit.tri.data")?,
        en: words(r, "bit.tri.en")?,
        module: words(r, "bit.tri.module")?,
    };
    let wires = WireTable {
        module: words(r, "bit.wires.module")?,
        name: words(r, "bit.wires.name")?,
        members: pairs(r, "bit.wires.members")?,
        kind: r.column("bit.wires.kind", |v: u8| (v <= MEMBER_LOAD).then_some(v))?,
        a: words(r, "bit.wires.a")?,
        b: words(r, "bit.wires.b")?,
    };
    let strings = r.strings("bit.strings.offsets", "bit.strings.bytes")?;

    let n_mod = r.same_len(&[
        ("bit.modules.alive", modules.alive.len()),
        ("bit.modules.name", modules.name.len()),
        ("bit.modules.scopes", modules.scopes.len()),
    ])?;
    let n_nodes = r.same_len(&[
        ("bit.nodes.alive", nodes.alive.len()),
        ("bit.nodes.dp_region", nodes.dp_region.len()),
        ("bit.nodes.fanin", nodes.fanin.len()),
        ("bit.nodes.kind", nodes.kind.len()),
        ("bit.nodes.module", nodes.module.len()),
        ("bit.nodes.origin", nodes.origin.len()),
    ])?;
    let n_ports = r.same_len(&[
        ("bit.ports.bit", ports.bit.len()),
        ("bit.ports.dir", ports.dir.len()),
        ("bit.ports.driver", ports.driver.len()),
        ("bit.ports.module", ports.module.len()),
        ("bit.ports.name", ports.name.len()),
        ("bit.ports.vector", ports.vector.len()),
    ])?;
    let n_seqs = r.same_len(&[
        ("bit.seq.async", seqs.async_.len()),
        ("bit.seq.ctrl", seqs.ctrl.len()),
        ("bit.seq.data", seqs.data.len()),
        ("bit.seq.flags", seqs.flags.len()),
        ("bit.seq.kind", seqs.kind.len()),
        ("bit.seq.name", seqs.name.len()),
        ("bit.seq.node", seqs.node.len()),
        ("bit.seq.sync", seqs.sync.len()),
    ])?;
    let n_cells = r.same_len(&[
        ("bit.cells.alive", cells.alive.len()),
        ("bit.cells.dp_region", cells.dp_region.len()),
        ("bit.cells.kind", cells.kind.len()),
        ("bit.cells.libcell", cells.libcell.len()),
        ("bit.cells.module", cells.module.len()),
        ("bit.cells.n_out", cells.n_out.len()),
        ("bit.cells.name", cells.name.len()),
        ("bit.cells.origin", cells.origin.len()),
        ("bit.cells.pins", cells.pins.len()),
    ])?;
    let n_insts = r.same_len(&[
        ("bit.insts.alive", insts.alive.len()),
        ("bit.insts.callee", insts.callee.len()),
        ("bit.insts.module", insts.module.len()),
        ("bit.insts.name", insts.name.len()),
        ("bit.insts.origin", insts.origin.len()),
        ("bit.insts.pins", insts.pins.len()),
    ])?;
    let n_tris = r.same_len(&[
        ("bit.tri.alive", tris.alive.len()),
        ("bit.tri.cell", tris.cell.len()),
        ("bit.tri.data", tris.data.len()),
        ("bit.tri.en", tris.en.len()),
        ("bit.tri.module", tris.module.len()),
    ])?;
    r.same_len(&[
        ("bit.wires.module", wires.module.len()),
        ("bit.wires.name", wires.name.len()),
        ("bit.wires.members", wires.members.len()),
    ])?;
    let n_members = r.same_len(&[
        ("bit.wires.kind", wires.kind.len()),
        ("bit.wires.a", wires.a.len()),
        ("bit.wires.b", wires.b.len()),
    ])?;
    let n_str = strings.len();

    let bad = |name: &str, what: &str| Err(r.malformed(name, what));
    // A literal needs a node below `n_nodes`; NONE is never a real literal.
    if !node_count_ok(n_nodes) {
        return bad(
            "bit.nodes.alive",
            "the node count is not between 1 and 2^31 - 1",
        );
    }
    // The node count is within the limit, so `2 * n_nodes` fits and a literal is below it.
    let lit_lim = 2 * n_nodes;
    let lit_below = |c: &Column<u32>, none: bool| below(c, lit_lim, none);
    if !below(&modules.name, n_str, false) {
        return bad("bit.modules.name", "a name is not a string");
    }

    // Ports.
    if !below(&ports.module, n_mod, false) {
        return bad("bit.ports.module", "a port is not in a module");
    }
    if !below(&ports.name, n_str, false) {
        return bad("bit.ports.name", "a name is not a string");
    }

    // Sequential elements.
    if !below(&seqs.name, n_str, false) {
        return bad("bit.seq.name", "a name is not a string");
    }
    if !below(&seqs.node, n_nodes, true) {
        return bad(
            "bit.seq.node",
            "an element names a node that does not exist",
        );
    }
    if !seqs
        .ctrl
        .iter()
        .all(|&[a, b]| a < lit_lim && (b == NONE || b < lit_lim))
    {
        return bad(
            "bit.seq.ctrl",
            "a control literal names a node that does not exist",
        );
    }
    if !lit_below(&seqs.data, false) {
        return bad("bit.seq.data", "a literal names a node that does not exist");
    }
    if !lit_below(&seqs.async_, true) {
        return bad(
            "bit.seq.async",
            "a literal names a node that does not exist",
        );
    }
    if !lit_below(&seqs.sync, true) {
        return bad("bit.seq.sync", "a literal names a node that does not exist");
    }

    // Cells.
    if !below(&cells.module, n_mod, false) {
        return bad("bit.cells.module", "a cell is not in a module");
    }
    if !below(&cells.name, n_str, false) {
        return bad("bit.cells.name", "a name is not a string");
    }
    // The master pins of the fixed cells fill the pool exactly: an input then an output row
    // per fixed cell, in cell order. The pin counts of the other kinds are the verifier's.
    let mut master_total = 0u64;
    for ((kind, pins), n_out) in cells
        .kind
        .iter()
        .zip(cells.pins.iter())
        .zip(cells.n_out.iter())
    {
        if *kind == CellKind::Fixed {
            cells
                .master_start
                .push(u32::try_from(master_total).unwrap_or(NONE));
            master_total += u64::from(pins[1]) + u64::from(*n_out);
        } else {
            cells.master_start.push(NONE);
        }
    }
    if master_total != u64::from(cells.master_pin.len()) {
        return bad(
            "bit.cell_pins.master_pin",
            "the master pin rows do not match the input counts and the output counts of the \
             fixed cells",
        );
    }
    if !ranges_fit(&cells.pins, cells.pin_lit.len()) {
        return bad(
            "bit.cells.pins",
            "an input range is past the cell pin literals",
        );
    }
    if !lit_below(&cells.pin_lit, false) {
        return bad(
            "bit.cell_pins.lit",
            "a literal names a node that does not exist",
        );
    }

    // Instances.
    if !below(&insts.module, n_mod, false) {
        return bad("bit.insts.module", "an instance is not in a module");
    }
    if !below(&insts.callee, n_mod, false) {
        return bad(
            "bit.insts.callee",
            "an instance names a module that does not exist",
        );
    }
    if !below(&insts.name, n_str, false) {
        return bad("bit.insts.name", "a name is not a string");
    }
    if !ranges_fit(&insts.pins, insts.pin_lit.len()) {
        return bad(
            "bit.insts.pins",
            "an input range is past the instance pin literals",
        );
    }
    if !lit_below(&insts.pin_lit, false) {
        return bad(
            "bit.inst_pins.lit",
            "a literal names a node that does not exist",
        );
    }

    // Ports and nodes refer to each other, so they are checked together. An input port
    // is driven by the uncomplemented literal of an input node that names it back.
    for (i, (dir, driver)) in ports.dir.iter().zip(ports.driver.iter()).enumerate() {
        let ok = match dir {
            BitPortDir::In => {
                let node = driver >> 1;
                driver & 1 == 0
                    && node < n_nodes
                    && *nodes.kind.get(node) == NodeKind::Input
                    && usize::try_from(nodes.fanin.get(node)[0]) == Ok(i)
            }
            BitPortDir::Out => *driver < lit_lim,
            BitPortDir::TriOut => *driver < n_tris,
            BitPortDir::Inout => *driver == NONE,
        };
        if !ok {
            return bad(
                "bit.ports.driver",
                "a driver does not name an existing object, or an input port is not driven \
                 by its own input node",
            );
        }
    }
    // The number of output ports of each module bounds the outputs of its instances.
    let mut out_ports = vec![0u32; n_mod as usize];
    for (dir, module) in ports.dir.iter().zip(ports.module.iter()) {
        if *dir == BitPortDir::Out {
            out_ports[*module as usize] += 1;
        }
    }
    // Node 0 is the only constant: alive, no fanin, in no module, no tag.
    for (i, ((kind, module), fanin)) in nodes
        .kind
        .iter()
        .zip(nodes.module.iter())
        .zip(nodes.fanin.iter())
        .enumerate()
    {
        if (i == 0) != (*kind == NodeKind::Const0) {
            return bad(
                "bit.nodes.kind",
                "only node 0 is the constant, and node 0 is",
            );
        }
        if (i == 0) != (*module == NONE) || (i != 0 && *module >= n_mod) {
            return bad(
                "bit.nodes.module",
                "a node is not in a module (only node 0 is in none)",
            );
        }
        if i == 0 {
            if !*nodes.alive.get(0) {
                return bad("bit.nodes.alive", "node 0 is not alive");
            }
            if nodes.dp_region.get(0).is_some() {
                return bad("bit.nodes.dp_region", "node 0 has a region tag");
            }
        }
        let [x, y] = *fanin;
        let ok = match kind {
            NodeKind::Const0 => x == 0 && y == 0,
            NodeKind::And | NodeKind::Xor => x < lit_lim && y < lit_lim,
            NodeKind::Input => {
                x < n_ports && *ports.dir.get(x) == BitPortDir::In && ports.module.get(x) == module
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => x < n_seqs,
            NodeKind::CellOut => x < n_cells && *cells.n_out.get(x) > y,
            NodeKind::InstOut => x < n_insts && y < out_ports[*insts.callee.get(x) as usize],
        };
        if !ok {
            return bad(
                "bit.nodes.fanin",
                "a fanin does not name an existing object",
            );
        }
    }

    // Tri-state port nodes.
    if !below(&tris.module, n_mod, false) {
        return bad("bit.tri.module", "a tri-state port node is not in a module");
    }
    if !lit_below(&tris.en, false) {
        return bad("bit.tri.en", "a literal names a node that does not exist");
    }
    if !lit_below(&tris.data, false) {
        return bad("bit.tri.data", "a literal names a node that does not exist");
    }

    // Scope trees: the rows of a module follow each other in scope order, a parent is a
    // smaller scope and there are at most as many rows as the module has scopes.
    let scope_rows = ScopeTable {
        module: words(r, "bit.scopes.module")?,
        name: words(r, "bit.scopes.name")?,
        parent: words(r, "bit.scopes.parent")?,
        inst_module: words(r, "bit.scopes.inst_module")?,
    };
    r.same_len(&[
        ("bit.scopes.module", scope_rows.module.len()),
        ("bit.scopes.name", scope_rows.name.len()),
        ("bit.scopes.parent", scope_rows.parent.len()),
        ("bit.scopes.inst_module", scope_rows.inst_module.len()),
    ])?;
    if !below(&scope_rows.inst_module, n_str, true) {
        return bad(
            "bit.scopes.inst_module",
            "a scope names a module name that is not a string",
        );
    }
    // No module is NONE; the empty name is not a second encoding of it.
    if scope_rows
        .inst_module
        .iter()
        .any(|&v| v != NONE && strings.get(v).is_empty())
    {
        return bad(
            "bit.scopes.inst_module",
            "a scope names the empty string as its module, where none is NONE",
        );
    }
    if !below(&scope_rows.module, n_mod, false) || !below(&scope_rows.name, n_str, false) {
        return bad(
            "bit.scopes.module",
            "a scope names a module or a string that does not exist",
        );
    }
    let mut next: Vec<u32> = vec![0; n_mod as usize];
    let mut last = NONE;
    for ((&m, &p), _) in scope_rows
        .module
        .iter()
        .zip(scope_rows.parent.iter())
        .zip(scope_rows.name.iter())
    {
        if m != last && next[m as usize] != 0 {
            return bad(
                "bit.scopes.module",
                "the rows of a module do not follow each other",
            );
        }
        last = m;
        let k = next[m as usize];
        next[m as usize] += 1;
        let ok = if k == 0 { p == NONE } else { p < k };
        if !ok {
            return bad("bit.scopes.parent", "a parent is not a smaller scope");
        }
    }
    // Wires.
    if !below(&wires.module, n_mod, false) {
        return bad("bit.wires.module", "a wire is not in a module");
    }
    if !below(&wires.name, n_str, false) {
        return bad("bit.wires.name", "a name is not a string");
    }
    if !ranges_fit(&wires.members, n_members) {
        return bad(
            "bit.wires.members",
            "a member range is past the member rows",
        );
    }
    for ((kind, a), b) in wires.kind.iter().zip(wires.a.iter()).zip(wires.b.iter()) {
        let (bound, ok_b) = match *kind {
            MEMBER_PORT => (n_ports, true),
            MEMBER_CELL_PIN => (n_cells, u16::try_from(*b).is_ok()),
            MEMBER_INST_PIN => (n_insts, *b < n_ports),
            MEMBER_DRIVE => (n_nodes, true),
            MEMBER_LOAD => (n_cells, true),
            _ => (0, false),
        };
        if *a >= bound || !ok_b {
            return bad(
                "bit.wires.a",
                "a wire member names a port, cell, instance or node that does not exist",
            );
        }
    }

    let mut ir = BitIr::from_tables(
        modules, nodes, ports, seqs, cells, insts, tris, wires, strings,
    );
    ir.scope_rows = scope_rows;
    // The boundary literals of the arithmetic regions.
    let a_lit = words(r, "bit.arith.lit")?;
    let a_mod = words(r, "bit.arith.module")?;
    let a_reg = r.dp_region_tags("bit.arith.region")?;
    let a_tag = words(r, "bit.arith.role_tag")?;
    let a_idx = words(r, "bit.arith.role_index")?;
    let a_add = words(r, "bit.arith.role_addend")?;
    let n_arith = r.same_len(&[
        ("bit.arith.lit", a_lit.len()),
        ("bit.arith.module", a_mod.len()),
        ("bit.arith.region", a_reg.len()),
        ("bit.arith.role_tag", a_tag.len()),
        ("bit.arith.role_index", a_idx.len()),
        ("bit.arith.role_addend", a_add.len()),
    ])?;
    let mut last: Option<((u32, u32), Role)> = None;
    for i in 0..n_arith {
        let (m, l) = (*a_mod.get(i), *a_lit.get(i));
        let Some(reg) = *a_reg.get(i) else {
            return Err(r.malformed("bit.arith.region", "a signal has no region"));
        };
        if m >= n_mod {
            return Err(r.malformed("bit.arith.module", "a signal is not in a module"));
        }
        if l >= lit_lim {
            return Err(r.malformed(
                "bit.arith.lit",
                "a literal names a node that does not exist",
            ));
        }
        let Some(role) = Role::from_code(*a_tag.get(i), *a_add.get(i), *a_idx.get(i)) else {
            return Err(r.malformed("bit.arith.role_tag", "a role is not allowed"));
        };
        let node = l >> 1;
        if node != 0 && (node >= n_nodes || *ir.nodes.module.get(node) != m) {
            return Err(r.malformed("bit.arith.lit", "a literal is not on a node of its module"));
        }
        let key = ((m, reg.raw()), role);
        if last.is_some_and(|p| p >= key) {
            return Err(r.malformed("bit.arith.role_tag", "the signals are not in order"));
        }
        last = Some(key);
        Arc::make_mut(&mut ir.arith)
            .entry(key.0)
            .or_default()
            .push((role, Lit::from_raw(l)));
    }
    // The boundary pin cells.
    let p_bit = words(r, "bit.pin_cells.bit")?;
    let p_module = words(r, "bit.pin_cells.module")?;
    let p_name = words(r, "bit.pin_cells.name")?;
    let p_out = words(r, "bit.pin_cells.output")?;
    let p_port = words(r, "bit.pin_cells.port")?;
    let p_scalar = words(r, "bit.pin_cells.scalar")?;
    let p_scope = words(r, "bit.pin_cells.scope")?;
    let n_pc = r.same_len(&[
        ("bit.pin_cells.bit", p_bit.len()),
        ("bit.pin_cells.module", p_module.len()),
        ("bit.pin_cells.name", p_name.len()),
        ("bit.pin_cells.output", p_out.len()),
        ("bit.pin_cells.port", p_port.len()),
        ("bit.pin_cells.scalar", p_scalar.len()),
        ("bit.pin_cells.scope", p_scope.len()),
    ])?;
    let mut last_key: Option<(u32, u32)> = None;
    for i in 0..n_pc {
        let (name, port) = (*p_name.get(i), *p_port.get(i));
        let key = (*p_module.get(i), name);
        if key.0 >= n_mod {
            return Err(r.malformed(
                "bit.pin_cells.module",
                "a boundary pin cell names a module that does not exist",
            ));
        }
        if name >= n_str || port >= n_str || *p_out.get(i) > 1 || *p_scalar.get(i) > 1 {
            return Err(r.malformed(
                "bit.pin_cells.name",
                "a boundary pin cell names a string that does not exist, or a direction or scalar flag that is not 0 or 1",
            ));
        }
        if *p_scalar.get(i) == 1 && *p_bit.get(i) != 0 {
            return Err(r.malformed(
                "bit.pin_cells.bit",
                "a boundary pin cell of a scalar port has a bit that is not 0",
            ));
        }
        if last_key.is_some_and(|l| l >= key) {
            return Err(r.malformed("bit.pin_cells.name", "the rows do not ascend strictly"));
        }
        last_key = Some(key);
        Arc::make_mut(&mut ir.pin_cells).insert(
            key,
            crate::ir::PinCell {
                scope: *p_scope.get(i),
                port,
                bit: *p_bit.get(i),
                scalar: *p_scalar.get(i) == 1,
                output: *p_out.get(i) == 1,
            },
        );
    }
    Ok(Arc::new(ir))
}

/// A row of the table of boundary pin cells with its key, the module and the name of the cell.
type PinRow = ((u32, u32), crate::ir::PinCell);

fn live<'a>(name: &'static str, c: &'a Column<bool>) -> RawSection<'a> {
    RawSection::mapped(name, ElemKind::U8, c, |b| u8::from(*b))
}

fn u32s<'a>(name: &'static str, c: &'a Column<u32>) -> RawSection<'a> {
    RawSection::pod(name, ElemKind::U32, c)
}

fn u32x2<'a>(name: &'static str, c: &'a Column<[u32; 2]>) -> RawSection<'a> {
    RawSection::pod(name, ElemKind::U32x2, c)
}

impl Extension for BitIr {
    fn def(&self) -> &'static ExtensionDef {
        &BIT
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (offsets, bytes) =
            RawSection::strings("bit.strings.offsets", "bit.strings.bytes", &self.strings)?;
        let (mods, nodes, ports, seqs) = (&self.modules, &self.nodes, &self.ports, &self.seqs);
        let (cells, insts, tris) = (&self.cells, &self.insts, &self.tris);
        let rows: Vec<ArithRow> = self
            .arith
            .iter()
            .flat_map(|(&(m, r), p)| p.iter().map(move |&(role, l)| (m, r, role, l.raw())))
            .collect();
        let col = |f: &dyn Fn(&ArithRow) -> u32| -> Vec<u32> { rows.iter().map(f).collect() };
        let pc: Vec<PinRow> = self.pin_cells.iter().map(|(&k, &p)| (k, p)).collect();
        let pcol = |f: &dyn Fn(&PinRow) -> u32| -> Vec<u32> { pc.iter().map(f).collect() };
        let all = vec![
            RawSection::words("bit.arith.lit", &col(&|x| x.3)),
            RawSection::words("bit.arith.module", &col(&|x| x.0)),
            RawSection::words("bit.arith.region", &col(&|x| x.1)),
            RawSection::words("bit.arith.role_addend", &col(&|x| x.2.code().1)),
            RawSection::words("bit.arith.role_index", &col(&|x| x.2.code().2)),
            RawSection::words("bit.arith.role_tag", &col(&|x| x.2.code().0)),
            u32s("bit.cell_pins.lit", &cells.pin_lit),
            RawSection::mapped(
                "bit.cell_pins.master_pin",
                ElemKind::U32,
                &cells.master_pin,
                |p| u32::from(*p),
            ),
            live("bit.cells.alive", &cells.alive),
            RawSection::dp_region_tags("bit.cells.dp_region", &cells.dp_region),
            RawSection::mapped("bit.cells.kind", ElemKind::U8, &cells.kind, |k| k.code()),
            u32s("bit.cells.libcell", &cells.libcell),
            u32s("bit.cells.module", &cells.module),
            u32s("bit.cells.n_out", &cells.n_out),
            u32s("bit.cells.name", &cells.name),
            u32s("bit.cells.origin", &cells.origin),
            u32x2("bit.cells.pins", &cells.pins),
            u32s("bit.inst_pins.lit", &insts.pin_lit),
            live("bit.insts.alive", &insts.alive),
            u32s("bit.insts.callee", &insts.callee),
            u32s("bit.insts.module", &insts.module),
            u32s("bit.insts.name", &insts.name),
            u32s("bit.insts.origin", &insts.origin),
            u32x2("bit.insts.pins", &insts.pins),
            live("bit.modules.alive", &mods.alive),
            u32s("bit.modules.name", &mods.name),
            u32s("bit.modules.scopes", &mods.scopes),
            live("bit.nodes.alive", &nodes.alive),
            RawSection::dp_region_tags("bit.nodes.dp_region", &nodes.dp_region),
            u32x2("bit.nodes.fanin", &nodes.fanin),
            RawSection::mapped("bit.nodes.kind", ElemKind::U8, &nodes.kind, |k| k.code()),
            u32s("bit.nodes.module", &nodes.module),
            u32s("bit.nodes.origin", &nodes.origin),
            RawSection::words("bit.pin_cells.bit", &pcol(&|x| x.1.bit)),
            RawSection::words("bit.pin_cells.module", &pcol(&|x| x.0.0)),
            RawSection::words("bit.pin_cells.name", &pcol(&|x| x.0.1)),
            RawSection::words("bit.pin_cells.output", &pcol(&|x| u32::from(x.1.output))),
            RawSection::words("bit.pin_cells.port", &pcol(&|x| x.1.port)),
            RawSection::words("bit.pin_cells.scalar", &pcol(&|x| u32::from(x.1.scalar))),
            RawSection::words("bit.pin_cells.scope", &pcol(&|x| x.1.scope)),
            u32s("bit.ports.bit", &ports.bit),
            RawSection::mapped("bit.ports.dir", ElemKind::U8, &ports.dir, |d| d.code()),
            u32s("bit.ports.driver", &ports.driver),
            u32s("bit.ports.module", &ports.module),
            u32s("bit.ports.name", &ports.name),
            RawSection::pod("bit.ports.vector", ElemKind::U8, &ports.vector),
            u32s("bit.scopes.inst_module", &self.scope_rows.inst_module),
            u32s("bit.scopes.module", &self.scope_rows.module),
            u32s("bit.scopes.name", &self.scope_rows.name),
            u32s("bit.scopes.parent", &self.scope_rows.parent),
            u32s("bit.seq.async", &seqs.async_),
            u32x2("bit.seq.ctrl", &seqs.ctrl),
            u32s("bit.seq.data", &seqs.data),
            RawSection::pod("bit.seq.flags", ElemKind::U8, &seqs.flags),
            RawSection::mapped("bit.seq.kind", ElemKind::U8, &seqs.kind, |k| k.code()),
            u32s("bit.seq.name", &seqs.name),
            u32s("bit.seq.node", &seqs.node),
            u32s("bit.seq.sync", &seqs.sync),
            bytes,
            offsets,
            live("bit.tri.alive", &tris.alive),
            u32s("bit.tri.cell", &tris.cell),
            u32s("bit.tri.data", &tris.data),
            u32s("bit.tri.en", &tris.en),
            u32s("bit.tri.module", &tris.module),
            u32s("bit.wires.a", &self.wires.a),
            u32s("bit.wires.b", &self.wires.b),
            RawSection::pod("bit.wires.kind", ElemKind::U8, &self.wires.kind),
            u32x2("bit.wires.members", &self.wires.members),
            u32s("bit.wires.module", &self.wires.module),
            u32s("bit.wires.name", &self.wires.name),
        ];
        Ok(all)
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<BitIr>()
            .is_some_and(|o| BitIr::content_eq(self, o))
    }

    fn changed_units(&self, since: &dyn Extension) -> Option<Vec<u32>> {
        Some(BitIr::changed_units(self, since.downcast_ref::<BitIr>()?))
    }

    /// Counts and retags dead rows too: a dead node or cell keeps its tag until a dissolve or
    /// merge, like a live one.
    fn retag(&self, from: DpRegionId, to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        if to == Some(from) || !self.has_dp_region(from) {
            return None;
        }
        let mut out = self.clone();
        match to {
            None => out.clear_dp_region(from),
            Some(into) => out.merge_dp_region(into, from),
        };
        Some(Arc::new(out))
    }

    fn clear_dp_regions(&self, regions: &[DpRegionId]) -> (Option<Arc<dyn Extension>>, Vec<bool>) {
        let (out, hits) = self.clear_dp_regions_batch(regions);
        (out.map(|x| Arc::new(x) as Arc<dyn Extension>), hits)
    }

    /// Live nodes and cells only, as the verifier counts them.
    fn dp_region_modules(&self, region: DpRegionId) -> Vec<u32> {
        let nodes = &self.nodes;
        let cells = &self.cells;
        let mut out: Vec<u32> = (0..nodes.dp_region.len())
            .filter(|&i| *nodes.alive.get(i) && *nodes.dp_region.get(i) == Some(region))
            .map(|i| *nodes.module.get(i))
            .chain(
                (0..cells.dp_region.len())
                    .filter(|&i| *cells.alive.get(i) && *cells.dp_region.get(i) == Some(region))
                    .map(|i| *cells.module.get(i)),
            )
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn dp_region_tag_end(&self) -> u32 {
        self.nodes
            .dp_region
            .iter()
            .chain(self.cells.dp_region.iter())
            .flatten()
            .map(|r| r.raw() + 1)
            .chain(self.arith.keys().map(|(_, r)| r + 1))
            .max()
            .unwrap_or(0)
    }
}
