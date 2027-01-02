//! The checkpoint sections: one per column, plus the name store.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::num::NonZeroU8;

use rayon::prelude::*;
use std::sync::Arc;

use bytemuck::Pod;
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{
    DpRegionId, GroupId, InstId, LayerId, LibCellId, ModuleId, NameId, NetId, PortId, RegionId,
    ScopeId,
};

use craft_core::names::NameLookup;
use craft_core::scope::ScopeState;

use super::error::CheckpointError;
use super::format::{CHUNK_ROWS, ElemKind};
use super::reader::{Reader, Stored};
use crate::column::{ChunkSource, Column};
use crate::constraints::Constraints;
use crate::corners::{Corner, match_cells};
use crate::design::Design;
use crate::ext::{ExtReader, Extension, ExtensionDef, SectionRegistry};
use crate::libset::{LibSet, LoadedLib, finish_lib, open_lib};
use crate::scenarios::ScenarioDef;
use crate::tables::{
    BlockageKind, BlockageTable, BusKind, BusTable, DpRegionTable, GroupTable, InstOrigin,
    InstTable, IoPinTable, MasterRef, ModuleTable, NO_LAYER, NetTable, PinTable, PlaceStatus,
    PortDir, PortTable, RegionKind, RegionRectTable, RegionTable, RowTable, ScopeTable, SegTable,
    TrackDir, TrackTable, is_normalised,
};
use crate::tracks::TrackMask;

#[path = "route_sections.rs"]
mod route;

/// One section of the format, for the generated documentation.
#[derive(Copy, Clone, Debug)]
pub struct SectionDoc {
    /// The section name.
    pub name: &'static str,
    /// The element type.
    pub kind: ElemKind,
    /// Why the column exists.
    pub doc: &'static str,
}

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The sections of the corners after corner 0, sorted by name. They are written only when the
/// design has more than one corner, all five together (rows per corner after the first; the
/// digests and paths per library, in corner order), so a checkpoint of one corner has the
/// bytes and the hash it had before corners.
pub const CORNER_SECTIONS: &[SectionDoc] = &[
    sd(
        "corner.digest",
        ElemKind::U8,
        "The body digest of each library file of the corners after the first, 32 bytes per library, in the order of corner.path. The checkpoint reopens each file and compares.",
    ),
    sd(
        "corner.lib_count",
        ElemKind::U32,
        "The number of library files of each corner after the first, in corner order.",
    ),
    sd(
        "corner.name",
        ElemKind::U32,
        "The name of each corner after the first as a name ID, in declaration order.",
    ),
    sd(
        "corner.path",
        ElemKind::U32,
        "The path of each library file of the corners after the first as a name ID, as it was given, corner by corner, in LibCellId order of the corner.",
    ),
    sd(
        "corner.rc",
        ElemKind::U32,
        "The RC corner name of each corner after the first as a name ID.",
    ),
];

/// The optional section of the modes of the constraint files, written only when a file is in a
/// mode other than `default`, so a checkpoint of one mode has the bytes and the hash it had
/// before modes.
pub const MODE_SECTIONS: &[SectionDoc] = &[sd(
    "constraints.modes",
    ElemKind::U8,
    "The mode of each constraint file, in the order of the files of constraints.bytes: the postcard encoding of a list of strings, one per file. Written only when some file is in a mode other than default. The reader checks that the list has one name per file, that no name is empty, that some name is not default, and that encoding the decoded list gives the same bytes (canonical form).",
)];

/// The optional sections of the scenarios, sorted by name. They are written only when the
/// design declares scenarios, all four together (one row per scenario, in declaration order).
pub const SCENARIO_SECTIONS: &[SectionDoc] = &[
    sd(
        "scenario.checks",
        ElemKind::U8,
        "The checks of each scenario: bit 0 setup, bit 1 hold. 1, 2 or 3; 0 is not allowed.",
    ),
    sd(
        "scenario.corner",
        ElemKind::U32,
        "The corner of each scenario as a name ID. The corner must be a corner of the design.",
    ),
    sd(
        "scenario.mode",
        ElemKind::U32,
        "The mode of each scenario as a name ID. The mode must be a mode of the constraints, or default when the design has no constraint file.",
    ),
    sd(
        "scenario.name",
        ElemKind::U32,
        "The name of each scenario as a name ID. Names are unique and not empty.",
    ),
];

/// The optional section of the RC networks, written only when the design stores some, so a
/// checkpoint without parasitics has the bytes and the hash it had before them.
pub const PARASITICS_SECTIONS: &[SectionDoc] = &[sd(
    "para.record",
    ElemKind::U8,
    "The RC networks: a format byte (1), then the postcard encoding of the list of RC corners in ascending name order, each with its name and its networks by net ID in ascending order (nodes with an optional pin ID, a point and an optional layer, resistors, ground capacitances and coupling capacitors, in kOhm and fF). Written only when the design stores a network. The reader checks the format byte and the canonical form, that each RC corner is the RC corner of a corner of the design and is listed once, that it has a network, that each net is live, that each pin is a live pin of its net, that each layer is a layer of the library set, that every node index is in range, that there is one ground capacitance per node, and that every resistance and capacitance is a finite number of at least 0 (and not negative zero).",
)];

/// The optional sections of the mask data of the track patterns, written only when some pattern
/// has a mask, so a checkpoint without track masks has the bytes and the hash it had before
/// them.
pub const TRACK_MASK_SECTIONS: &[SectionDoc] = &[
    sd(
        "tracks.mask",
        ElemKind::U8,
        "The mask of the first track of each pattern (DEF TRACKS MASK), from 1; 0 for tracks without a mask. Written only when some pattern has a mask, with tracks.same_mask. The reader checks one row per pattern and that some row is not 0.",
    ),
    sd(
        "tracks.same_mask",
        ElemKind::U8,
        "1 when every track of the pattern has the mask of the first one (DEF SAMEMASK), 0 when the tracks cycle through the masks of the layer. The reader checks that it is 0 or 1, and 0 for a pattern without a mask.",
    ),
];

/// The groups of optional sections. A group is all there or none, and is written only when
/// the design needs it.
pub const OPTIONAL_GROUPS: &[&[SectionDoc]] = &[
    CORNER_SECTIONS,
    MODE_SECTIONS,
    SCENARIO_SECTIONS,
    PARASITICS_SECTIONS,
    TRACK_MASK_SECTIONS,
];

/// Every section, sorted by name.
pub const SECTIONS: &[SectionDoc] = &[
    sd(
        "blockages.alive",
        ElemKind::U8,
        "Tells live blockages from deleted rows.",
    ),
    sd(
        "blockages.kind",
        ElemKind::U8,
        "What each blockage keeps out: 0 placement, 1 soft placement, 2 partial placement, 3 routing.",
    ),
    sd(
        "blockages.layer",
        ElemKind::U32,
        "The layer of each routing blockage, or 4294967295 for none.",
    ),
    sd(
        "blockages.max_density",
        ElemKind::U64,
        "The density limit of each partial placement blockage in percent, as the bits of an IEEE 754 double. 0.0 for the other kinds.",
    ),
    sd(
        "blockages.rect_hi",
        ElemKind::I32x2,
        "The upper-right corner of the rectangle of each blockage.",
    ),
    sd(
        "blockages.rect_lo",
        ElemKind::I32x2,
        "The lower-left corner of the rectangle of each blockage.",
    ),
    sd(
        "buses.alive",
        ElemKind::U8,
        "Tells live bus declarations from deleted rows.",
    ),
    sd(
        "buses.kind",
        ElemKind::U8,
        "What the vector is: 0 port, 1 net.",
    ),
    sd(
        "buses.lsb",
        ElemKind::I32,
        "The index of the vector that is written last, so a writer repeats [3:0] versus [0:3].",
    ),
    sd(
        "buses.module",
        ElemKind::U32,
        "The module that declares each vector.",
    ),
    sd(
        "buses.msb",
        ElemKind::I32,
        "The index of the vector that is written first.",
    ),
    sd(
        "buses.name",
        ElemKind::U32,
        "The name of each vector, as a name ID.",
    ),
    sd(
        "constraints.bytes",
        ElemKind::U8,
        "The constraints of the design: a format byte (2), then the postcard encoding of the constraint files and commands, in order. The reader checks the format byte, that encoding the decoded value gives the same bytes (canonical form), that every number is finite and not negative zero, that every span ends after it starts, and that every file index names a listed file.",
    ),
    sd(
        "design.die",
        ElemKind::I32x2,
        "The die area as two rows: the lower-left corner, then the upper-right corner. No rows when the design has no die area.",
    ),
    sd(
        "design.top",
        ElemKind::U32,
        "One row: the top module of the netlist, or 4294967295 for none.",
    ),
    sd(
        "dp_addends.flags",
        ElemKind::U32,
        "The flags of each addend of the counter trees, in region order and then list order: bit 0 subtracted, bit 1 product, bits 2 and 3 the extension of a plain operand (0 none, 1 zero, 2 sign), bits 4 and 5 that a and b of a product are sign extensions, bit 6 a product by a constant.",
    ),
    sd(
        "dp_addends.shift",
        ElemKind::U32,
        "The left shift of each addend of the counter trees.",
    ),
    sd(
        "dp_addends.width_a",
        ElemKind::U32,
        "The number of bits of operand a (the factor a of a product) of each addend: all of them, or the low bits that an extension or a sign is taken from.",
    ),
    sd(
        "dp_addends.width_b",
        ElemKind::U32,
        "The number of bits of factor b of each addend; 0 for a plain operand.",
    ),
    sd(
        "dp_ports.inverted",
        ElemKind::U32,
        "Whether the net of each boundary signal carries the complement of the signal of its role, or the value of a constant signal: 0 or 1.",
    ),
    sd(
        "dp_ports.net",
        ElemKind::U32,
        "The net of each boundary signal of the arithmetic regions, in region order and then role order, or 4294967295 for a constant signal (the row of dp_ports.inverted is its value).",
    ),
    sd(
        "dp_ports.role_addend",
        ElemKind::U32,
        "The addend of each boundary signal of a counter tree; 0 for the other roles.",
    ),
    sd(
        "dp_ports.role_index",
        ElemKind::U32,
        "The bit index of each boundary signal: 0 for the carry-in and the carry-out.",
    ),
    sd(
        "dp_ports.role_tag",
        ElemKind::U32,
        "The role of each boundary signal: 0 operand a, 1 operand b, 2 carry-in, 3 sum, 4 carry-out, 5 operand or factor a and 6 factor b of an addend of a counter tree.",
    ),
    sd(
        "dp_regions.addend_count",
        ElemKind::U32,
        "The number of addends of the counter tree of each sum region, in the dp_addends sections; 0 for none and for every region that is no sum region. The counts add up to the length of the pool.",
    ),
    sd(
        "dp_regions.alive",
        ElemKind::U8,
        "Tells live regions from dissolved or merged ones.",
    ),
    sd(
        "dp_regions.arch",
        ElemKind::U32,
        "The architecture each arithmetic region is built as, as the code of a prefix adder: 0 for the Brent-Kung adder of the lowering and for a region with no arithmetic kind.",
    ),
    sd(
        "dp_regions.kind",
        ElemKind::U32,
        "The arithmetic kind of each region: 0 for none, 1 for an adder (sum bits and carry-out), 2 for a carry-out only, 3 for the read of a memory, 4 for a sum region (the partial products and counters of a multiplier or add tree, whose final adder is an adder region inside it).",
    ),
    sd(
        "dp_regions.name",
        ElemKind::U32,
        "The name of each region, as a name ID.",
    ),
    sd(
        "dp_regions.parent",
        ElemKind::U32,
        "The region that holds each arithmetic region, or 4294967295 for none: the operator region, or the sum region for its final adder. A region with a record is the parent of an adder region only if it is a sum region. 4294967295 for a region with no arithmetic kind.",
    ),
    sd(
        "dp_regions.port_count",
        ElemKind::U32,
        "The number of boundary nets of each region in the dp_ports sections; 0 for none. The counts add up to the length of the pool.",
    ),
    sd(
        "dp_regions.width",
        ElemKind::U32,
        "The operand width of each arithmetic region; 0 for a region with no arithmetic kind.",
    ),
    sd(
        "gcell_grid.alive",
        ElemKind::U8,
        "Tells live gcell grid patterns from deleted rows.",
    ),
    sd(
        "gcell_grid.axis",
        ElemKind::U8,
        "The axis of each pattern: 0 lines at X positions, 1 lines at Y positions.",
    ),
    sd(
        "gcell_grid.count",
        ElemKind::U32,
        "The number of grid lines of each pattern (DEF DO), at least 1.",
    ),
    sd(
        "gcell_grid.start",
        ElemKind::I32,
        "The position of the first line of each pattern.",
    ),
    sd(
        "gcell_grid.step",
        ElemKind::I32,
        "The distance between the lines of each pattern, at least 1.",
    ),
    sd(
        "groups.alive",
        ElemKind::U8,
        "Tells live groups from deleted rows.",
    ),
    sd(
        "groups.name",
        ElemKind::U32,
        "The name of each group, as a name ID.",
    ),
    sd(
        "groups.region",
        ElemKind::U32,
        "The region each group is bound to, or 4294967295 for none.",
    ),
    sd(
        "insts.alive",
        ElemKind::U8,
        "Tells live instances from deleted rows, so IDs stay stable.",
    ),
    sd(
        "insts.dp_region",
        ElemKind::U32,
        "The datapath region of each instance, or 4294967295 for none.",
    ),
    sd(
        "insts.group",
        ElemKind::U32,
        "The group each instance belongs to, or 4294967295 for none.",
    ),
    sd(
        "insts.keep",
        ElemKind::U8,
        "Whether each instance is kept, the RTL declared the register it was made from with `(* keep *)`: 0 no, 1 yes; the reader rejects another value (DB0106).",
    ),
    sd(
        "insts.master",
        ElemKind::U32x2,
        "What each instance is an instance of: [0, library cell] or [1, module].",
    ),
    sd(
        "insts.name",
        ElemKind::U32,
        "The name of each instance, as a name ID.",
    ),
    sd(
        "insts.orient",
        ElemKind::U8,
        "The orientation of each instance: 0 N, 1 S, 2 E, 3 W, 4 FN, 5 FS, 6 FE, 7 FW. N for an unplaced instance; the reader rejects another value (DB0106).",
    ),
    sd(
        "insts.origin",
        ElemKind::U8,
        "Where each instance comes from: 0 the netlist, 1 inserted by a design-rule repair step.",
    ),
    sd(
        "insts.parent",
        ElemKind::U32,
        "The module that contains each instance.",
    ),
    sd(
        "insts.scope",
        ElemKind::U32,
        "The scope each instance lies in, a row of the scope table counted from 1, or 0 for none: the level of its module. The flat name of an instance in a scope is the path of the scope and its name (`insts.name`) joined; the reader rejects a scope that is not a row and, for a live instance, a scope of another module (DB0106).",
    ),
    sd(
        "insts.status",
        ElemKind::U8,
        "How firmly each instance is placed: 0 unplaced, 1 placed, 2 fixed.",
    ),
    sd(
        "insts.x",
        ElemKind::I32,
        "The X of the lower-left corner of the bounding box of each instance after orientation. 0 for an unplaced instance; the reader rejects another value (DB0106).",
    ),
    sd(
        "insts.y",
        ElemKind::I32,
        "The Y of the lower-left corner of the bounding box of each instance after orientation. 0 for an unplaced instance; the reader rejects another value (DB0106).",
    ),
    sd(
        "iopins.alive",
        ElemKind::U8,
        "Tells live I/O pins from deleted rows.",
    ),
    sd(
        "iopins.at",
        ElemKind::I32x2,
        "The location of each I/O pin. The shape is relative to it. (0, 0) for an unplaced pin; the reader rejects another value (DB0106).",
    ),
    sd(
        "iopins.layer",
        ElemKind::U32,
        "The layer of the shape of each I/O pin, or 4294967295 for none.",
    ),
    sd(
        "iopins.orient",
        ElemKind::U8,
        "The orientation of each I/O pin, coded as insts.orient. N for an unplaced pin; the reader rejects another value (DB0106).",
    ),
    sd(
        "iopins.port",
        ElemKind::U32,
        "The port of the top module that each I/O pin belongs to.",
    ),
    sd(
        "iopins.shape_hi",
        ElemKind::I32x2,
        "The upper-right corner of the shape of each I/O pin, relative to its location.",
    ),
    sd(
        "iopins.shape_lo",
        ElemKind::I32x2,
        "The lower-left corner of the shape of each I/O pin, relative to its location.",
    ),
    sd(
        "iopins.status",
        ElemKind::U8,
        "How firmly each I/O pin is placed, coded as insts.status.",
    ),
    sd(
        "libset.corner",
        ElemKind::U32,
        "The corner of the library set as a name ID. No rows when the design has no library set.",
    ),
    sd(
        "libset.digest",
        ElemKind::U8,
        "The body digest of each library file, 32 bytes per library, in the order of libset.path. The checkpoint reopens each file and compares.",
    ),
    sd(
        "libset.path",
        ElemKind::U32,
        "The path of each library file as a name ID, as it was given and never made absolute, in LibCellId order.",
    ),
    sd(
        "modules.alive",
        ElemKind::U8,
        "Tells live modules from deleted rows.",
    ),
    sd(
        "modules.name",
        ElemKind::U32,
        "The name of each module, as a name ID.",
    ),
    sd(
        "names.bytes",
        ElemKind::U8,
        "The UTF-8 text of all names, one after the other, so names round-trip exactly.",
    ),
    sd(
        "names.offsets",
        ElemKind::U64,
        "Where each name starts in names.bytes, plus the end. One more than the name count.",
    ),
    sd(
        "nets.alive",
        ElemKind::U8,
        "Tells live nets from deleted rows.",
    ),
    sd(
        "nets.bit",
        ElemKind::I32,
        "The bit index of a net that is one bit of a bus, or -2147483648 for a scalar net.",
    ),
    sd(
        "nets.constant",
        ElemKind::U8,
        "The logic value a net is tied to: 0 none, 1 zero, 2 one.",
    ),
    sd(
        "nets.name",
        ElemKind::U32,
        "The name of each net, as a name ID.",
    ),
    sd(
        "nets.parent",
        ElemKind::U32,
        "The module that contains each net.",
    ),
    sd(
        "nets.scope",
        ElemKind::U32,
        "The scope each net lies in, a row of the scope table counted from 1, or 0 for none: the level of its module. The reader rejects a scope that is not a row, a live net of a scope of another module and a net named `<const0>` or `<const1>` in a scope (DB0106).",
    ),
    sd(
        "pins.alive",
        ElemKind::U8,
        "Tells live pins from deleted rows.",
    ),
    sd(
        "pins.bit",
        ElemKind::I32,
        "The bit of the vector port of a module master that a pin is on, or -2147483648 for none.",
    ),
    sd(
        "pins.inst",
        ElemKind::U32,
        "The instance that owns each pin.",
    ),
    sd(
        "pins.net",
        ElemKind::U32,
        "The net each pin connects to, or 4294967295 for none.",
    ),
    sd(
        "pins.port",
        ElemKind::U32,
        "The port name of each pin, as a name ID.",
    ),
    sd(
        "ports.alive",
        ElemKind::U8,
        "Tells live ports from deleted rows.",
    ),
    sd(
        "ports.bit",
        ElemKind::I32,
        "The bit of a port that is one bit of a vector, or -2147483648 for a scalar port.",
    ),
    sd(
        "ports.dir",
        ElemKind::U8,
        "The direction of each port: 0 input, 1 output, 2 inout.",
    ),
    sd(
        "ports.module",
        ElemKind::U32,
        "The module that owns each port. Ports of one module in row order are the positional connection order.",
    ),
    sd(
        "ports.name",
        ElemKind::U32,
        "The name of each port, as a name ID.",
    ),
    sd(
        "ports.net",
        ElemKind::U32,
        "The net inside the module that each port connects to, or 4294967295 for none.",
    ),
    sd(
        "region_rects.alive",
        ElemKind::U8,
        "Tells live region rectangles from deleted rows.",
    ),
    sd(
        "region_rects.rect_hi",
        ElemKind::I32x2,
        "The upper-right corner of each region rectangle.",
    ),
    sd(
        "region_rects.rect_lo",
        ElemKind::I32x2,
        "The lower-left corner of each region rectangle.",
    ),
    sd(
        "region_rects.region",
        ElemKind::U32,
        "The region each rectangle belongs to.",
    ),
    sd(
        "regions.alive",
        ElemKind::U8,
        "Tells live regions from deleted rows.",
    ),
    sd(
        "regions.kind",
        ElemKind::U8,
        "What each region is for: 0 fence, 1 guide, 2 plain, 3 inclusive.",
    ),
    sd(
        "regions.name",
        ElemKind::U32,
        "The name of each region, as a name ID.",
    ),
    sd(
        "rows.alive",
        ElemKind::U8,
        "Tells live placement rows from deleted rows.",
    ),
    sd(
        "rows.count",
        ElemKind::U32,
        "The number of sites in each placement row.",
    ),
    sd(
        "rows.name",
        ElemKind::U32,
        "The name of each placement row, as a name ID.",
    ),
    sd(
        "rows.orient",
        ElemKind::U8,
        "The orientation of each placement row.",
    ),
    sd(
        "rows.origin",
        ElemKind::I32x2,
        "The origin of the first site of each row.",
    ),
    sd(
        "rows.site",
        ElemKind::U32,
        "The site name of each row, as a name ID.",
    ),
    sd(
        "rows.step",
        ElemKind::I32x2,
        "The distance between sites in each row. A vertical row has an X of 0. (0, 0) for a row of one site, which has no direction and no spacing; the reader rejects another value (DB0106).",
    ),
    sd(
        "scopes.before_cells",
        ElemKind::U32,
        "How many cells of the parent scope precede each scope in the instance order of the parent, which keeps the order of the netlist when the hierarchy is written back.",
    ),
    sd(
        "scopes.def",
        ElemKind::U32,
        "The definition of the module of each scope, as a name ID: the module itself when it is no copy.",
    ),
    sd(
        "scopes.module",
        ElemKind::U32,
        "The module each scope is an instance of, as a name ID (the empty name when none is told).",
    ),
    sd(
        "scopes.name",
        ElemKind::U32,
        "The name of each scope, as a name ID: the instance name in the parent scope: one path segment, or several for a name with a `/`, none empty.",
    ),
    sd(
        "scopes.owner",
        ElemKind::U32,
        "The module whose tree of scopes each scope is in, or 4294967295 for a scope whose module was dropped by a compaction. Every module has its own tree.",
    ),
    sd(
        "scopes.parent",
        ElemKind::U32,
        "The parent of each scope: 0 for the top of the tree of its module, else a scope of the same module with a smaller number. The scopes are counted from 1.",
    ),
    sd(
        "scopes.path",
        ElemKind::U32,
        "The flat path of each scope inside its module, as a name ID: the path of the parent and the name joined with `/`. The reader checks that it is the join and that no two scopes of a module have one path.",
    ),
    sd(
        "scopes.seq",
        ElemKind::U32,
        "The place of each scope among the scopes of its parent that have the same `scopes.before_cells`.",
    ),
    sd(
        "scopes.state",
        ElemKind::U8,
        "What the hierarchy record holds of the border of each scope: 0 dissolved (no ports, pins or nets), 1 kept; the reader rejects another value (DB0106).",
    ),
    sd(
        "segs.a",
        ElemKind::I32x2,
        "One end of each route segment, or the lower left corner of a rectangle.",
    ),
    sd(
        "segs.alive",
        ElemKind::U8,
        "Tells live route segments from deleted rows.",
    ),
    sd(
        "segs.b",
        ElemKind::I32x2,
        "The other end of each route segment, or the upper right corner of a rectangle. A path is horizontal or vertical.",
    ),
    sd(
        "segs.ext_a",
        ElemKind::I32,
        "The extension of each path past `a`, at least 0; i32::MIN for the DEF default (half the width for regular wiring, 0 for special wiring) and for a rectangle or virtual connection.",
    ),
    sd(
        "segs.ext_b",
        ElemKind::I32,
        "The extension of each path past `b`, as `segs.ext_a`.",
    ),
    sd(
        "segs.form",
        ElemKind::U8,
        "What each row describes: 0 path, 1 rectangle (DEF RECT), 2 virtual connection (DEF VIRTUAL).",
    ),
    sd(
        "segs.kind",
        ElemKind::U8,
        "The wiring of each row: 0 regular (DEF NETS), 1 special (DEF SPECIALNETS).",
    ),
    sd(
        "segs.layer",
        ElemKind::U32,
        "The layer of each route segment.",
    ),
    sd(
        "segs.mask",
        ElemKind::U8,
        "The mask of each row (DEF MASK), from 1; 0 for a shape without a mask. A virtual connection has none.",
    ),
    sd(
        "segs.net",
        ElemKind::U32,
        "The net each route segment belongs to.",
    ),
    sd(
        "segs.shape",
        ElemKind::U8,
        "The DEF special wiring SHAPE of each row: 0 none, then RING, PADRING, BLOCKRING, STRIPE, FOLLOWPIN, IOWIRE, COREWIRE, BLOCKWIRE, BLOCKAGEWIRE, FILLWIRE, FILLWIREOPC, DRCFILL as 1 to 12.",
    ),
    sd(
        "segs.status",
        ElemKind::U8,
        "The route status of each row: 0 ROUTED, 1 FIXED, 2 COVER, 3 NOSHIELD.",
    ),
    sd(
        "segs.width",
        ElemKind::I32,
        "The wire width of each path, at least 1; 0 for a rectangle or virtual connection.",
    ),
    sd(
        "tracks.alive",
        ElemKind::U8,
        "Tells live track patterns from deleted rows.",
    ),
    sd(
        "tracks.count",
        ElemKind::U32,
        "The number of tracks in each pattern.",
    ),
    sd(
        "tracks.dir",
        ElemKind::U8,
        "The direction of each pattern: 0 tracks at X positions, 1 tracks at Y positions.",
    ),
    sd(
        "tracks.layer",
        ElemKind::U32,
        "The layer of each track pattern.",
    ),
    sd(
        "tracks.start",
        ElemKind::I32,
        "The position of the first track of each pattern.",
    ),
    sd(
        "tracks.step",
        ElemKind::I32,
        "The distance between tracks in each pattern.",
    ),
    sd(
        "via_def_rects.hi",
        ElemKind::I32x2,
        "The upper right corner of each rectangle of the fixed via definitions, in definition order.",
    ),
    sd(
        "via_def_rects.layer",
        ElemKind::U32,
        "The layer of each rectangle of the fixed via definitions.",
    ),
    sd(
        "via_def_rects.lo",
        ElemKind::I32x2,
        "The lower left corner of each rectangle of the fixed via definitions.",
    ),
    sd(
        "via_def_rects.mask",
        ElemKind::U32,
        "The mask of each rectangle of the fixed via definitions, from 1; 0 for none. The cuts of a definition all have a mask or all have none.",
    ),
    sd(
        "via_defs.alive",
        ElemKind::U8,
        "Tells live via definitions from deleted rows.",
    ),
    sd(
        "via_defs.bottom",
        ElemKind::U32,
        "The lower layer of each via definition.",
    ),
    sd(
        "via_defs.cut",
        ElemKind::U32,
        "The cut layer of each via definition.",
    ),
    sd(
        "via_defs.cut_size",
        ElemKind::I32x2,
        "The cut width and height of each generated via; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.cut_spacing",
        ElemKind::I32x2,
        "The x and y spacing between the cut edges of each generated via; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.enc_bottom",
        ElemKind::I32x2,
        "The enclosure of the cut array by the bottom layer; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.enc_top",
        ElemKind::I32x2,
        "The enclosure of the cut array by the top layer; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.generated",
        ElemKind::U8,
        "1 for a via made by a via rule (DEF VIAS with VIARULE), 0 for a fixed via of rectangles.",
    ),
    sd(
        "via_defs.name",
        ElemKind::U32,
        "The name of each via definition, as a name ID.",
    ),
    sd(
        "via_defs.offset_bottom",
        ElemKind::I32x2,
        "The extra offset of the bottom layer shape; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.offset_top",
        ElemKind::I32x2,
        "The extra offset of the top layer shape; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.origin",
        ElemKind::I32x2,
        "The offset of all shapes of a generated via; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.pattern",
        ElemKind::U32,
        "The cut pattern of a generated via, as a name ID; u32::MAX for none.",
    ),
    sd(
        "via_defs.rect_count",
        ElemKind::U32,
        "The number of rectangles of each via definition in the via_def_rects sections; 0 for a generated via. The counts add up to the length of the pool.",
    ),
    sd(
        "via_defs.rowcol",
        ElemKind::U32x2,
        "The cut rows and columns of a generated via, each at least 1; (0, 0) for a fixed via.",
    ),
    sd(
        "via_defs.rule",
        ElemKind::U32,
        "The via rule of a generated via, as a name ID; 0 for a fixed via.",
    ),
    sd(
        "via_defs.top",
        ElemKind::U32,
        "The upper layer of each via definition.",
    ),
    sd(
        "vias.alive",
        ElemKind::U8,
        "Tells live vias from deleted rows.",
    ),
    sd("vias.at", ElemKind::I32x2, "The origin of each via."),
    sd(
        "vias.def",
        ElemKind::U32,
        "The via definition of each via: an index into the vias of the library set, or a via definition ID of the design (see vias.def_kind).",
    ),
    sd(
        "vias.def_kind",
        ElemKind::U8,
        "0 when vias.def is a library via, 1 when it is a design via definition.",
    ),
    sd(
        "vias.kind",
        ElemKind::U8,
        "The wiring of each via: 0 regular, 1 special.",
    ),
    sd(
        "vias.mask",
        ElemKind::U32,
        "The masks of each via as three hexadecimal digits, below 0x1000: the mask on the top, the cut and the bottom layer, 0 for none (DEF MASK viaMaskNum).",
    ),
    sd("vias.net", ElemKind::U32, "The net each via belongs to."),
    sd(
        "vias.orient",
        ElemKind::U8,
        "The orientation of each via around its origin.",
    ),
    sd(
        "vias.shape",
        ElemKind::U8,
        "The DEF special wiring SHAPE of each via, coded as segs.shape.",
    ),
    sd(
        "vias.status",
        ElemKind::U8,
        "The route status of each via: 0 ROUTED, 1 FIXED, 2 COVER, 3 NOSHIELD.",
    ),
];

/// The code of an orientation. An explicit table, so enum order can change safely.
#[must_use]
pub(crate) fn orient_code(o: Orient) -> u8 {
    match o {
        Orient::N => 0,
        Orient::S => 1,
        Orient::E => 2,
        Orient::W => 3,
        Orient::FN => 4,
        Orient::FS => 5,
        Orient::FE => 6,
        Orient::FW => 7,
    }
}

/// The orientation with this code, if any.
#[must_use]
pub(crate) fn orient_from_code(c: u8) -> Option<Orient> {
    Some(match c {
        0 => Orient::N,
        1 => Orient::S,
        2 => Orient::E,
        3 => Orient::W,
        4 => Orient::FN,
        5 => Orient::FS,
        6 => Orient::FE,
        7 => Orient::FW,
        _ => return None,
    })
}

/// The code of a placement status.
#[must_use]
pub(crate) fn status_code(s: PlaceStatus) -> u8 {
    match s {
        PlaceStatus::Unplaced => 0,
        PlaceStatus::Placed => 1,
        PlaceStatus::Fixed => 2,
    }
}

/// The placement status with this code, if any.
#[must_use]
pub(crate) fn status_from_code(c: u8) -> Option<PlaceStatus> {
    Some(match c {
        0 => PlaceStatus::Unplaced,
        1 => PlaceStatus::Placed,
        2 => PlaceStatus::Fixed,
        _ => return None,
    })
}

/// The code of a port direction.
#[must_use]
pub(crate) fn dir_code(d: PortDir) -> u8 {
    match d {
        PortDir::Input => 0,
        PortDir::Output => 1,
        PortDir::Inout => 2,
    }
}

/// The port direction with this code, if any.
#[must_use]
pub(crate) fn dir_from_code(c: u8) -> Option<PortDir> {
    Some(match c {
        0 => PortDir::Input,
        1 => PortDir::Output,
        2 => PortDir::Inout,
        _ => return None,
    })
}

/// The code of a bus kind.
#[must_use]
pub(crate) fn bus_kind_code(k: BusKind) -> u8 {
    match k {
        BusKind::Port => 0,
        BusKind::Net => 1,
    }
}

/// The bus kind with this code, if any.
#[must_use]
pub(crate) fn bus_kind_from_code(c: u8) -> Option<BusKind> {
    Some(match c {
        0 => BusKind::Port,
        1 => BusKind::Net,
        _ => return None,
    })
}

/// The code of a track direction.
#[must_use]
pub(crate) fn track_dir_code(d: TrackDir) -> u8 {
    match d {
        TrackDir::X => 0,
        TrackDir::Y => 1,
    }
}

/// The track direction with this code, if any.
#[must_use]
pub(crate) fn track_dir_from_code(c: u8) -> Option<TrackDir> {
    Some(match c {
        0 => TrackDir::X,
        1 => TrackDir::Y,
        _ => return None,
    })
}

/// The code of a blockage kind.
#[must_use]
pub(crate) fn blockage_kind_code(k: BlockageKind) -> u8 {
    match k {
        BlockageKind::Placement => 0,
        BlockageKind::PlacementSoft => 1,
        BlockageKind::PlacementPartial => 2,
        BlockageKind::Routing => 3,
    }
}

/// The blockage kind with this code, if any.
#[must_use]
pub(crate) fn blockage_kind_from_code(c: u8) -> Option<BlockageKind> {
    Some(match c {
        0 => BlockageKind::Placement,
        1 => BlockageKind::PlacementSoft,
        2 => BlockageKind::PlacementPartial,
        3 => BlockageKind::Routing,
        _ => return None,
    })
}

/// The code of an instance origin.
#[must_use]
pub(crate) fn inst_origin_code(o: InstOrigin) -> u8 {
    match o {
        InstOrigin::Netlist => 0,
        InstOrigin::Repair => 1,
        InstOrigin::Hold => 2,
    }
}

/// The instance origin with this code, if any.
#[must_use]
pub(crate) fn inst_origin_from_code(c: u8) -> Option<InstOrigin> {
    Some(match c {
        0 => InstOrigin::Netlist,
        1 => InstOrigin::Repair,
        2 => InstOrigin::Hold,
        _ => return None,
    })
}

/// The code of a region kind.
#[must_use]
pub(crate) fn region_kind_code(k: RegionKind) -> u8 {
    match k {
        RegionKind::Fence => 0,
        RegionKind::Guide => 1,
        RegionKind::Plain => 2,
        RegionKind::Inclusive => 3,
    }
}

/// The region kind with this code, if any.
#[must_use]
pub(crate) fn region_kind_from_code(c: u8) -> Option<RegionKind> {
    Some(match c {
        0 => RegionKind::Fence,
        1 => RegionKind::Guide,
        2 => RegionKind::Plain,
        3 => RegionKind::Inclusive,
        _ => return None,
    })
}

/// The code of a constant net value: 0 none, 1 zero, 2 one.
#[must_use]
pub(crate) fn constant_code(c: Option<bool>) -> u8 {
    match c {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

/// A section as the writer sees it: chunks of little-endian bytes made on demand.
///
/// The writer checks that chunk `i` holds the bytes of `rows` clipped to the chunk, so a
/// section that disagrees with its own row count fails the write.
pub struct RawSection<'a> {
    /// The section name.
    pub name: &'static str,
    /// The element type.
    pub kind: ElemKind,
    /// The number of elements.
    pub rows: u64,
    /// Chunk `i` as little-endian bytes.
    pub chunk: Box<dyn Fn(usize) -> Vec<u8> + 'a>,
    /// The same section of an open checkpoint, when it holds these bytes: the writer copies
    /// it and does not call `chunk`.
    pub stored: Option<Stored>,
}

impl<'a> RawSection<'a> {
    /// A section of datapath region tags: one `u32` per row, `u32::MAX` for no tag. This is
    /// the encoding that `ExtReader::dp_region_tags` reads.
    #[must_use]
    pub fn dp_region_tags(name: &'static str, c: &'a Column<Option<DpRegionId>>) -> RawSection<'a> {
        RawSection::mapped(name, ElemKind::U32, c, |t| {
            t.map_or(u32::MAX, DpRegionId::raw)
        })
    }

    /// A section of `U32` words that it owns.
    #[must_use]
    pub fn words(name: &'static str, words: &[u32]) -> RawSection<'static> {
        owned(name, ElemKind::U32, le(words))
    }

    /// A section that holds the values of `c` as they are. `T` must be `kind.size()` bytes.
    #[must_use]
    pub fn pod<T: Pod>(name: &'static str, kind: ElemKind, c: &'a Column<T>) -> RawSection<'a> {
        col(name, kind, c, le)
    }

    /// A section that holds `f` applied to each value of `c`. `U` must be `kind.size()` bytes.
    #[must_use]
    pub fn mapped<T: Clone, U: Pod>(
        name: &'static str,
        kind: ElemKind,
        c: &'a Column<T>,
        f: impl Fn(&T) -> U + 'a,
    ) -> RawSection<'a> {
        col(name, kind, c, move |chunk| mapped(chunk, &f))
    }

    /// The pair `(offsets, bytes)` that holds the strings of `c`. `offsets` is a `U64`
    /// section of `len + 1` running byte offsets and `bytes` is a `U8` section with the
    /// text. One pass finds where each chunk starts, so a chunk is made without scanning the
    /// strings before it.
    ///
    /// # Errors
    /// `Malformed` when the names are not `<p>.offsets` and `<p>.bytes` with the same
    /// prefix `<p>` (the reader sets the row limit of a section from its suffix), or the text
    /// is larger than `u64::MAX` bytes.
    pub fn strings(
        offsets: &'static str,
        bytes: &'static str,
        c: &'a Column<Arc<str>>,
    ) -> Result<(RawSection<'a>, RawSection<'a>), CheckpointError> {
        string_sections(offsets, bytes, c)
    }
}

const CHUNK: usize = CHUNK_ROWS as usize;

/// Little-endian bytes of plain values (the host is little-endian, see `checkpoint`).
fn le<T: Pod>(v: &[T]) -> Vec<u8> {
    bytemuck::cast_slice(v).to_vec()
}

fn mapped<T, U: Pod>(c: &[T], f: impl Fn(&T) -> U) -> Vec<u8> {
    le(&c.iter().map(f).collect::<Vec<U>>())
}

fn col<'a, T: Clone + 'a>(
    name: &'static str,
    kind: ElemKind,
    c: &'a Column<T>,
    enc: impl Fn(&[T]) -> Vec<u8> + 'a,
) -> RawSection<'a> {
    RawSection {
        stored: c.stored(name),
        name,
        kind,
        rows: u64::from(c.len()),
        chunk: Box::new(move |i| {
            if let Some(bytes) = c.chunk_bytes(i, name) {
                bytes
            } else if i < c.chunk_count() {
                enc(c.chunk(i))
            } else {
                Vec::new()
            }
        }),
    }
}

fn master(m: MasterRef) -> [u32; 2] {
    match m {
        MasterRef::LibCell(c) => [0, c.raw()],
        MasterRef::Module(m) => [1, m.raw()],
    }
}

/// A section made from bytes it owns.
fn owned(name: &'static str, kind: ElemKind, data: Vec<u8>) -> RawSection<'static> {
    let size = kind.size();
    RawSection {
        stored: None,
        name,
        kind,
        rows: (data.len() / size) as u64,
        chunk: Box::new(move |i| {
            let per = CHUNK * size;
            let lo = i.saturating_mul(per).min(data.len());
            let hi = lo.saturating_add(per).min(data.len());
            data[lo..hi].to_vec()
        }),
    }
}

/// The ID of each of `wanted` in the name store: its first row. One scan, stopping at the last
/// name found.
fn name_ids(names: &Column<Arc<str>>, wanted: &[&str]) -> Result<Vec<u32>, CheckpointError> {
    let mut ids: Vec<Option<u32>> = vec![None; wanted.len()];
    let mut missing = wanted.len();
    for i in 0..names.len() {
        if missing == 0 {
            break;
        }
        let name: &str = crate::db::name_at(names, i);
        for (w, slot) in wanted.iter().zip(&mut ids) {
            if slot.is_none() && *w == name {
                *slot = Some(i);
                missing -= 1;
            }
        }
    }
    wanted
        .iter()
        .zip(ids)
        .map(|(w, id)| {
            id.ok_or_else(|| CheckpointError::Malformed {
                what: format!("name {w} is not in the name store"),
            })
        })
        .collect()
}

/// The `corner.*` sections: none for a design of one corner. The names must be in the name
/// store.
fn corner_sections(
    d: &Design,
    names: &Column<Arc<str>>,
) -> Result<Vec<RawSection<'static>>, CheckpointError> {
    let extra = d.corners.get(1..).unwrap_or_default();
    if extra.is_empty() {
        return Ok(Vec::new());
    }
    let mut wanted: Vec<&str> = Vec::new();
    for c in extra {
        wanted.push(&c.name);
        wanted.push(&c.rc);
        wanted.extend(c.libs.libs.iter().map(|l| l.path.as_str()));
    }
    let mut ids = name_ids(names, &wanted)?.into_iter();
    let (mut name, mut rc, mut count, mut path, mut digest) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for c in extra {
        name.extend(ids.next());
        rc.extend(ids.next());
        count.push(
            u32::try_from(c.libs.libs.len()).map_err(|_| CheckpointError::Malformed {
                what: "a corner has too many libraries".into(),
            })?,
        );
        for l in &c.libs.libs {
            path.extend(ids.next());
            digest.extend_from_slice(&l.digest);
        }
    }
    Ok(vec![
        owned("corner.digest", ElemKind::U8, digest),
        owned("corner.lib_count", ElemKind::U32, le(&count)),
        owned("corner.name", ElemKind::U32, le(&name)),
        owned("corner.path", ElemKind::U32, le(&path)),
        owned("corner.rc", ElemKind::U32, le(&rc)),
    ])
}

/// The `constraints.modes` section: none when every constraint file is in `default`.
fn mode_sections(d: &Design) -> Result<Vec<RawSection<'static>>, CheckpointError> {
    let bytes = d
        .constraints
        .modes_bytes()
        .map_err(|e| CheckpointError::Malformed {
            what: format!("constraint modes do not encode: {e}"),
        })?;
    Ok(bytes
        .map(|b| owned("constraints.modes", ElemKind::U8, b))
        .into_iter()
        .collect())
}

/// The `tracks.mask` and `tracks.same_mask` sections: none for a design whose track patterns
/// have no mask. The track table holds a few patterns per layer, so the copy is small.
fn track_mask_sections(d: &Design) -> Vec<RawSection<'static>> {
    let masks = &d.tracks.mask;
    if masks.iter().all(Option::is_none) {
        return Vec::new();
    }
    let first = masks.iter().map(|m| m.map_or(0, |m| m.first.get()));
    let same = masks.iter().map(|m| u8::from(m.is_some_and(|m| m.same)));
    vec![
        owned("tracks.mask", ElemKind::U8, first.collect()),
        owned("tracks.same_mask", ElemKind::U8, same.collect()),
    ]
}

/// The mask data of `len` track patterns, all without a mask when the sections are absent.
fn load_track_masks(r: &Reader, len: u32) -> Result<Column<Option<TrackMask>>, CheckpointError> {
    let mut out = Column::default();
    let stored = r
        .manifest()
        .sections
        .iter()
        .any(|s| s.name == "tracks.mask");
    if !stored {
        for _ in 0..len {
            out.push(None);
        }
        return Ok(out);
    }
    let first = load(r, "tracks.mask", Some::<u8>)?;
    let same = load(r, "tracks.same_mask", flag)?;
    table_len(&[
        ("tracks.layer", len),
        ("tracks.mask", first.len()),
        ("tracks.same_mask", same.len()),
    ])?;
    let mut any = false;
    for (&first, &same) in first.iter().zip(same.iter()) {
        let mask = NonZeroU8::new(first).map(|first| TrackMask { first, same });
        if mask.is_none() && same {
            return Err(bad(
                "tracks.same_mask",
                "is set on a pattern without a mask",
            ));
        }
        any |= mask.is_some();
        out.push(mask);
    }
    // Without a mask the writer leaves the sections out.
    if !any {
        return Err(bad("tracks.mask", "has no mask in any row"));
    }
    Ok(out)
}

/// The `para.record` section: none for a design that stores no RC network. Its chunks are
/// encoded as the writer asks for them ([`crate::parasitics::Encoder`]).
fn parasitics_sections(d: &Design) -> Result<Vec<RawSection<'_>>, CheckpointError> {
    if d.parasitics.is_empty() {
        return Ok(Vec::new());
    }
    let bad = |e: postcard::Error| CheckpointError::Malformed {
        what: format!("RC networks do not encode: {e}"),
    };
    let enc = crate::parasitics::Encoder::new(&d.parasitics).map_err(bad)?;
    let per = CHUNK as u64;
    Ok(vec![RawSection {
        stored: None,
        name: "para.record",
        kind: ElemKind::U8,
        rows: enc.len(),
        // An encoding error cannot happen for these types; an empty chunk fails the write
        // with the wrong length.
        chunk: Box::new(move |i| {
            let lo = (i as u64).saturating_mul(per);
            enc.bytes(lo..lo.saturating_add(per)).unwrap_or_default()
        }),
    }])
}

/// The `scenario.*` sections: none for a design that declares no scenario. The names must be
/// in the name store.
fn scenario_sections(
    d: &Design,
    names: &Column<Arc<str>>,
) -> Result<Vec<RawSection<'static>>, CheckpointError> {
    if d.scenarios.is_empty() {
        return Ok(Vec::new());
    }
    let mut wanted: Vec<&str> = Vec::new();
    for s in &d.scenarios {
        wanted.extend([s.name.as_str(), s.corner.as_str(), s.mode.as_str()]);
    }
    let mut ids = name_ids(names, &wanted)?.into_iter();
    let (mut name, mut corner, mut mode, mut checks) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for s in &d.scenarios {
        name.extend(ids.next());
        corner.extend(ids.next());
        mode.extend(ids.next());
        checks.push(u8::from(s.setup) | (u8::from(s.hold) << 1));
    }
    Ok(vec![
        owned("scenario.checks", ElemKind::U8, checks),
        owned("scenario.corner", ElemKind::U32, le(&corner)),
        owned("scenario.mode", ElemKind::U32, le(&mode)),
        owned("scenario.name", ElemKind::U32, le(&name)),
    ])
}

/// `libset.corner`, `libset.digest` and `libset.path`. The corner and the paths must be in
/// the name store.
fn libset_sections(
    d: &Design,
    names: &Column<Arc<str>>,
) -> Result<[RawSection<'static>; 3], CheckpointError> {
    let (mut corner, mut path, mut digest) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(libs) = &d.libs {
        let wanted: Vec<&str> = std::iter::once(libs.corner.as_str())
            .chain(libs.libs.iter().map(|l| l.path.as_str()))
            .collect();
        let mut ids = name_ids(names, &wanted)?
            .into_iter()
            .map(Ok::<u32, CheckpointError>);
        // The first name is the corner, the rest are the paths.
        if let Some(id) = ids.next() {
            corner.push(id?);
        }
        for (l, id) in libs.libs.iter().zip(ids) {
            path.push(id?);
            digest.extend_from_slice(&l.digest);
        }
    }
    Ok([
        owned("libset.corner", ElemKind::U32, le(&corner)),
        owned("libset.digest", ElemKind::U8, digest),
        owned("libset.path", ElemKind::U32, le(&path)),
    ])
}

/// The core sections and the sections of every extension in `d`, sorted by name.
///
/// # Errors
/// `Malformed` when an extension is stored under another name than its definition, does not
/// write exactly the sections of its definition, or names a section that another one has.
pub(crate) fn all_sections<'a>(
    d: &'a Design,
    names: &'a Column<Arc<str>>,
) -> Result<Vec<RawSection<'a>>, CheckpointError> {
    let mut out = design_sections(d, names)?;
    out.extend(corner_sections(d, names)?);
    out.extend(mode_sections(d)?);
    out.extend(scenario_sections(d, names)?);
    out.extend(parasitics_sections(d)?);
    out.extend(track_mask_sections(d));
    for (key, ext) in &d.extensions {
        let def = ext.def();
        if def.name != *key {
            return Err(CheckpointError::Malformed {
                what: format!("extension {key} is stored under the name of {}", def.name),
            });
        }
        let secs = ext.sections()?;
        let same = secs.len() == def.sections.len()
            && secs
                .iter()
                .zip(def.sections)
                .all(|(s, doc)| s.name == doc.name && s.kind == doc.kind);
        if !same {
            return Err(CheckpointError::Malformed {
                what: format!("extension {key} does not write the sections of its definition"),
            });
        }
        out.extend(secs);
    }
    out.sort_by(|a, b| a.name.cmp(b.name));
    if let Some(w) = out.windows(2).find(|w| w[0].name == w[1].name) {
        return Err(bad(w[0].name, "is written twice"));
    }
    Ok(out)
}

/// The sections of a design, in [`SECTIONS`] order.
///
/// `names` is the full name store, which can hold more names than `d.names`.
pub(crate) fn design_sections<'a>(
    d: &'a Design,
    names: &'a Column<Arc<str>>,
) -> Result<Vec<RawSection<'a>>, CheckpointError> {
    design_sections_with(d, names, name_sections(names)?)
}

/// [`design_sections`] with the sections `names.offsets` and `names.bytes` given: a spill
/// writes only the names that are not on disk yet, and need not look at the others.
#[allow(clippy::too_many_lines, reason = "one line per section")]
fn design_sections_with<'a>(
    d: &'a Design,
    names: &'a Column<Arc<str>>,
    (offsets, bytes): (RawSection<'a>, RawSection<'a>),
) -> Result<Vec<RawSection<'a>>, CheckpointError> {
    use ElemKind::{I32, I32x2, U8, U32, U32x2, U64};
    let id = |c: &[NameId]| mapped(c, |n| n.raw());
    let alive = |c: &[bool]| mapped(c, |b| u8::from(*b));
    let (modules, insts, nets, pins, rows) = (&d.modules, &d.insts, &d.nets, &d.pins, &d.rows);
    let (ports, buses, scopes) = (&d.ports, &d.buses, &d.scopes);
    let (tracks, io_pins) = (&d.tracks, &d.io_pins);
    let (blockages, regions, region_rects) = (&d.blockages, &d.regions, &d.region_rects);
    let (groups, segs, dp_regions) = (&d.groups, &d.segs, &d.dp_regions);
    let die = d.die;
    let die = RawSection {
        stored: None,
        name: "design.die",
        kind: I32x2,
        rows: if die.is_some() { 2 } else { 0 },
        chunk: Box::new(move |i| match die {
            Some(r) if i == 0 => le(&[[r.lo.x, r.lo.y], [r.hi.x, r.hi.y]]),
            _ => Vec::new(),
        }),
    };
    let top = d.top.map_or(u32::MAX, ModuleId::raw);
    let top = RawSection {
        stored: None,
        name: "design.top",
        kind: U32,
        rows: 1,
        chunk: Box::new(move |i| if i == 0 { le(&[top]) } else { Vec::new() }),
    };
    let constraints = owned(
        "constraints.bytes",
        U8,
        d.constraints
            .to_bytes()
            .map_err(|e| CheckpointError::Malformed {
                what: format!("constraints do not encode: {e}"),
            })?,
    );
    let pt = |c: &[Point]| mapped(c, |q| [q.x, q.y]);
    let [lib_corner, lib_digest, lib_path] = libset_sections(d, names)?;
    let mut out = vec![
        col("blockages.alive", U8, &blockages.alive, alive),
        col("blockages.kind", U8, &blockages.kind, |c| {
            mapped(c, |k| blockage_kind_code(*k))
        }),
        col("blockages.layer", U32, &blockages.layer, le),
        col("blockages.max_density", U64, &blockages.max_density, |c| {
            mapped(c, |x| x.to_bits())
        }),
        col("blockages.rect_hi", I32x2, &blockages.rect, |c| {
            mapped(c, |r| [r.hi.x, r.hi.y])
        }),
        col("blockages.rect_lo", I32x2, &blockages.rect, |c| {
            mapped(c, |r| [r.lo.x, r.lo.y])
        }),
        col("buses.alive", U8, &buses.alive, alive),
        col("buses.kind", U8, &buses.kind, |c| {
            mapped(c, |k| bus_kind_code(*k))
        }),
        col("buses.lsb", I32, &buses.lsb, le),
        col("buses.module", U32, &buses.module, |c| {
            mapped(c, |x| x.raw())
        }),
        col("buses.msb", I32, &buses.msb, le),
        col("buses.name", U32, &buses.name, id),
        constraints,
        die,
        top,
        col("dp_regions.alive", U8, &dp_regions.alive, alive),
        col("dp_regions.name", U32, &dp_regions.name, id),
        col("dp_regions.addend_count", U32, &dp_regions.addends, |c| {
            mapped(c, |a| {
                a.as_ref()
                    .map_or(0, |a| u32::try_from(a.len()).unwrap_or(u32::MAX))
            })
        }),
        col("dp_regions.kind", U32, &dp_regions.record, |c| {
            mapped(c, |r| r.map_or(0, |r| r.kind.code()))
        }),
        col("dp_regions.arch", U32, &dp_regions.record, |c| {
            mapped(c, |r| r.map_or(0, |r| r.arch))
        }),
        col("dp_regions.width", U32, &dp_regions.record, |c| {
            mapped(c, |r| r.map_or(0, |r| r.width))
        }),
        col("dp_regions.parent", U32, &dp_regions.record, |c| {
            mapped(c, |r| {
                r.and_then(|r| r.parent).map_or(u32::MAX, DpRegionId::raw)
            })
        }),
        col("dp_regions.port_count", U32, &dp_regions.ports, |c| {
            mapped(c, |p| {
                p.as_ref()
                    .map_or(0, |p| u32::try_from(p.len()).unwrap_or(u32::MAX))
            })
        }),
        owned(
            "dp_ports.inverted",
            U32,
            dp_pool(dp_regions, |p| u32::from(p.2)),
        ),
        owned(
            "dp_ports.net",
            U32,
            dp_pool(dp_regions, |p| {
                p.1.map_or(u32::MAX, craft_core::id::NetId::raw)
            }),
        ),
        owned(
            "dp_ports.role_addend",
            U32,
            dp_pool(dp_regions, |p| p.0.code().1),
        ),
        owned(
            "dp_ports.role_index",
            U32,
            dp_pool(dp_regions, |p| p.0.code().2),
        ),
        owned(
            "dp_ports.role_tag",
            U32,
            dp_pool(dp_regions, |p| p.0.code().0),
        ),
        owned(
            "dp_addends.flags",
            U32,
            addend_pool(dp_regions, |a| a.flags()),
        ),
        owned(
            "dp_addends.shift",
            U32,
            addend_pool(dp_regions, |a| a.shift),
        ),
        owned(
            "dp_addends.width_a",
            U32,
            addend_pool(dp_regions, |a| a.width_a),
        ),
        owned(
            "dp_addends.width_b",
            U32,
            addend_pool(dp_regions, |a| a.width_b),
        ),
        col("groups.alive", U8, &groups.alive, alive),
        col("groups.name", U32, &groups.name, id),
        col("groups.region", U32, &groups.region, le),
        col("insts.alive", U8, &insts.alive, alive),
        col("insts.dp_region", U32, &insts.dp_region, |c| {
            mapped(c, |r| r.map_or(u32::MAX, DpRegionId::raw))
        }),
        col("insts.group", U32, &insts.group, le),
        col("insts.keep", U8, &insts.keep, |c| {
            mapped(c, |k| u8::from(*k))
        }),
        col("insts.master", U32x2, &insts.master, |c| {
            mapped(c, |m| master(*m))
        }),
        col("insts.name", U32, &insts.name, id),
        col("insts.orient", U8, &insts.orient, |c| {
            mapped(c, |o| orient_code(*o))
        }),
        col("insts.origin", U8, &insts.origin, |c| {
            mapped(c, |o| inst_origin_code(*o))
        }),
        col("insts.parent", U32, &insts.parent, |c| {
            mapped(c, |x| x.raw())
        }),
        col("insts.scope", U32, &insts.scope, |c| mapped(c, |s| s.raw())),
        col("insts.status", U8, &insts.status, |c| {
            mapped(c, |s| status_code(*s))
        }),
        col("insts.x", I32, &insts.x, le),
        col("insts.y", I32, &insts.y, le),
        col("iopins.alive", U8, &io_pins.alive, alive),
        col("iopins.at", I32x2, &io_pins.at, pt),
        col("iopins.layer", U32, &io_pins.layer, le),
        col("iopins.orient", U8, &io_pins.orient, |c| {
            mapped(c, |o| orient_code(*o))
        }),
        col("iopins.port", U32, &io_pins.port, |c| {
            mapped(c, |x| x.raw())
        }),
        col("iopins.shape_hi", I32x2, &io_pins.shape, |c| {
            mapped(c, |r| [r.hi.x, r.hi.y])
        }),
        col("iopins.shape_lo", I32x2, &io_pins.shape, |c| {
            mapped(c, |r| [r.lo.x, r.lo.y])
        }),
        col("iopins.status", U8, &io_pins.status, |c| {
            mapped(c, |s| status_code(*s))
        }),
        lib_corner,
        lib_digest,
        lib_path,
        col("modules.alive", U8, &modules.alive, alive),
        col("modules.name", U32, &modules.name, id),
        bytes,
        offsets,
        col("nets.alive", U8, &nets.alive, alive),
        col("nets.bit", I32, &nets.bit, le),
        col("nets.constant", U8, &nets.constant, |c| {
            mapped(c, |v| constant_code(*v))
        }),
        col("nets.name", U32, &nets.name, id),
        col("nets.parent", U32, &nets.parent, |c| mapped(c, |x| x.raw())),
        col("nets.scope", U32, &nets.scope, |c| mapped(c, |s| s.raw())),
        col("pins.alive", U8, &pins.alive, alive),
        col("pins.bit", I32, &pins.bit, le),
        col("pins.inst", U32, &pins.inst, |c| mapped(c, |x| x.raw())),
        col("pins.net", U32, &pins.net, |c| {
            mapped(c, |x| x.map_or(u32::MAX, NetId::raw))
        }),
        col("pins.port", U32, &pins.port, id),
        col("ports.alive", U8, &ports.alive, alive),
        col("ports.bit", I32, &ports.bit, le),
        col("ports.dir", U8, &ports.dir, |c| mapped(c, |d| dir_code(*d))),
        col("ports.module", U32, &ports.module, |c| {
            mapped(c, |x| x.raw())
        }),
        col("ports.name", U32, &ports.name, id),
        col("ports.net", U32, &ports.net, le),
        col("region_rects.alive", U8, &region_rects.alive, alive),
        col("region_rects.rect_hi", I32x2, &region_rects.rect, |c| {
            mapped(c, |r| [r.hi.x, r.hi.y])
        }),
        col("region_rects.rect_lo", I32x2, &region_rects.rect, |c| {
            mapped(c, |r| [r.lo.x, r.lo.y])
        }),
        col("region_rects.region", U32, &region_rects.region, |c| {
            mapped(c, |x| x.raw())
        }),
        col("regions.alive", U8, &regions.alive, alive),
        col("regions.kind", U8, &regions.kind, |c| {
            mapped(c, |k| region_kind_code(*k))
        }),
        col("regions.name", U32, &regions.name, id),
        col("rows.alive", U8, &rows.alive, alive),
        col("rows.count", U32, &rows.count, le),
        col("rows.name", U32, &rows.name, id),
        col("rows.orient", U8, &rows.orient, |c| {
            mapped(c, |o| orient_code(*o))
        }),
        col("rows.origin", I32x2, &rows.origin, pt),
        col("rows.site", U32, &rows.site, id),
        col("rows.step", I32x2, &rows.step, pt),
        col("scopes.before_cells", U32, &scopes.before_cells, le),
        col("scopes.def", U32, &scopes.def, id),
        col("scopes.module", U32, &scopes.module, id),
        col("scopes.name", U32, &scopes.name, id),
        col("scopes.owner", U32, &scopes.owner, |c| {
            mapped(c, |m| m.raw())
        }),
        col("scopes.parent", U32, &scopes.parent, |c| {
            mapped(c, |s| s.raw())
        }),
        col("scopes.path", U32, &scopes.path, id),
        col("scopes.seq", U32, &scopes.seq, le),
        col("scopes.state", U8, &scopes.state, |c| {
            mapped(c, |s| u8::from(*s == ScopeState::Kept))
        }),
        col("segs.a", I32x2, &segs.a, pt),
        col("segs.alive", U8, &segs.alive, alive),
        col("segs.b", I32x2, &segs.b, pt),
        col("segs.layer", U32, &segs.layer, |c| mapped(c, |x| x.raw())),
        col("segs.net", U32, &segs.net, |c| mapped(c, |x| x.raw())),
        col("segs.width", I32, &segs.width, le),
        col("tracks.alive", U8, &tracks.alive, alive),
        col("tracks.count", U32, &tracks.count, le),
        col("tracks.dir", U8, &tracks.dir, |c| {
            mapped(c, |d| track_dir_code(*d))
        }),
        col("tracks.layer", U32, &tracks.layer, |c| {
            mapped(c, |x| x.raw())
        }),
        col("tracks.start", I32, &tracks.start, le),
        col("tracks.step", I32, &tracks.step, le),
    ];
    out.extend(route::route_sections(d));
    out.sort_by(|a, b| a.name.cmp(b.name));
    Ok(out)
}

/// The boundary pool of the datapath regions, one little-endian word per entry, in region order.
fn dp_pool(t: &DpRegionTable, f: fn(&crate::dp_region::PortNet) -> u32) -> Vec<u8> {
    let words: Vec<u32> = (0..t.len())
        .flat_map(|i| {
            t.ports
                .get(i)
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(f)
                .collect::<Vec<u32>>()
        })
        .collect();
    le(&words)
}

/// The addend pool of the datapath regions, one little-endian word per entry, in region order.
fn addend_pool(t: &DpRegionTable, f: fn(&crate::dp_region::Addend) -> u32) -> Vec<u8> {
    let words: Vec<u32> = (0..t.len())
        .flat_map(|i| {
            t.addends
                .get(i)
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(f)
                .collect::<Vec<u32>>()
        })
        .collect();
    le(&words)
}

/// Reads the arithmetic columns of the datapath regions into `t`, which has `name` and `alive`.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "r reader, t table, k kind, n rows, c count, i row, j pool row; one loop over the regions that checks every column"
)]
fn load_dp_arith(r: &Reader, t: &mut DpRegionTable) -> Result<(), CheckpointError> {
    use crate::dp_region::{Addend, ArithKind, ArithRecord, Role};
    let kind = load(r, "dp_regions.kind", Some::<u32>)?;
    let width = load(r, "dp_regions.width", Some::<u32>)?;
    let arch = load(r, "dp_regions.arch", Some::<u32>)?;
    let parent = load(r, "dp_regions.parent", Some::<u32>)?;
    let count = load(r, "dp_regions.port_count", Some::<u32>)?;
    let acount = load(r, "dp_regions.addend_count", Some::<u32>)?;
    let aflags = load(r, "dp_addends.flags", Some::<u32>)?;
    let ashift = load(r, "dp_addends.shift", Some::<u32>)?;
    let awa = load(r, "dp_addends.width_a", Some::<u32>)?;
    let awb = load(r, "dp_addends.width_b", Some::<u32>)?;
    let aidx = load(r, "dp_ports.role_addend", Some::<u32>)?;
    let tag = load(r, "dp_ports.role_tag", Some::<u32>)?;
    let idx = load(r, "dp_ports.role_index", Some::<u32>)?;
    let net = load(r, "dp_ports.net", Some::<u32>)?;
    let inv = load(r, "dp_ports.inverted", move |v: u32| (v <= 1).then_some(v))?;
    let n = t.name.len();
    table_len(&[
        ("dp_regions.name", n),
        ("dp_regions.kind", kind.len()),
        ("dp_regions.width", width.len()),
        ("dp_regions.arch", arch.len()),
        ("dp_regions.parent", parent.len()),
        ("dp_regions.port_count", count.len()),
        ("dp_regions.addend_count", acount.len()),
    ])?;
    let pool = table_len(&[
        ("dp_ports.role_tag", tag.len()),
        ("dp_ports.role_addend", aidx.len()),
        ("dp_ports.role_index", idx.len()),
        ("dp_ports.net", net.len()),
        ("dp_ports.inverted", inv.len()),
    ])?;
    let apool = table_len(&[
        ("dp_addends.flags", aflags.len()),
        ("dp_addends.shift", ashift.len()),
        ("dp_addends.width_a", awa.len()),
        ("dp_addends.width_b", awb.len()),
    ])?;
    let mut at = 0u32;
    let mut aat = 0u32;
    for i in 0..n {
        let k = *kind.get(i);
        let rec = if k == 0 {
            if *width.get(i) != 0 || *parent.get(i) != u32::MAX || *arch.get(i) != 0 {
                return Err(bad(
                    "dp_regions.kind",
                    "is 0 on a region with a width, a parent or an architecture",
                ));
            }
            None
        } else {
            let kind = ArithKind::from_code(k)
                .ok_or_else(|| bad("dp_regions.kind", "has a value that is not allowed"))?;
            let p = *parent.get(i);
            if p != u32::MAX && p >= n {
                return Err(bad("dp_regions.parent", "is out of range"));
            }
            if *arch.get(i) != 0 && kind != ArithKind::Add {
                return Err(bad(
                    "dp_regions.arch",
                    "is not 0 on a region that is no adder",
                ));
            }
            Some(ArithRecord {
                kind,
                width: *width.get(i),
                parent: (p != u32::MAX).then(|| DpRegionId::new(p)),
                arch: *arch.get(i),
            })
        };
        let ac = *acount.get(i);
        if ac != 0 && !matches!(rec, Some(r) if r.kind == ArithKind::Sum) {
            return Err(bad(
                "dp_regions.addend_count",
                "is not 0 on a region that is no sum region",
            ));
        }
        let aend = aat
            .checked_add(ac)
            .filter(|&e| e <= apool)
            .ok_or_else(|| bad("dp_regions.addend_count", "runs past the addend pool"))?;
        let mut av = Vec::with_capacity(ac.min(1 << 16) as usize);
        for j in aat..aend {
            av.push(
                Addend::from_stored(*aflags.get(j), *awa.get(j), *awb.get(j), *ashift.get(j))
                    .ok_or_else(|| bad("dp_addends.flags", "has an addend that is not allowed"))?,
            );
        }
        aat = aend;
        t.addends.push((!av.is_empty()).then(|| Arc::from(av)));
        t.record.push(rec);
        let c = *count.get(i);
        let end = at
            .checked_add(c)
            .filter(|&e| e <= pool)
            .ok_or_else(|| bad("dp_regions.port_count", "runs past the boundary pool"))?;
        let mut v = Vec::with_capacity(c.min(1 << 16) as usize);
        for j in at..end {
            let role = Role::from_code(*tag.get(j), *aidx.get(j), *idx.get(j))
                .ok_or_else(|| bad("dp_ports.role_tag", "has a role that is not allowed"))?;
            let n = *net.get(j);
            v.push((
                role,
                (n != u32::MAX).then(|| NetId::new(n)),
                *inv.get(j) == 1,
            ));
        }
        at = end;
        t.ports.push((!v.is_empty()).then(|| Arc::from(v)));
    }
    if at != pool {
        return Err(bad("dp_ports.net", "has rows no region counts"));
    }
    if aat != apool {
        return Err(bad("dp_addends.flags", "has rows no region counts"));
    }
    Ok(())
}

/// `names.offsets` and `names.bytes`.
fn name_sections(
    names: &Column<Arc<str>>,
) -> Result<(RawSection<'_>, RawSection<'_>), CheckpointError> {
    string_sections("names.offsets", "names.bytes", names)
}

/// The offsets and bytes sections of a string pool. See [`RawSection::strings`].
fn string_sections<'a>(
    offsets_name: &'static str,
    bytes_name: &'static str,
    names: &'a Column<Arc<str>>,
) -> Result<(RawSection<'a>, RawSection<'a>), CheckpointError> {
    check_pool_names(offsets_name, bytes_name)?;
    let too_big = || CheckpointError::Malformed {
        what: format!("{offsets_name} and {bytes_name} are too large"),
    };
    let len = names.len();
    let whole = |s: Option<Stored>| s.filter(|s| s.chunks() == s.entry().chunks.len());
    if let (Some(offsets), Some(bytes)) = (
        whole(names.stored(offsets_name)),
        whole(names.stored(bytes_name)),
    ) {
        // The writer copies both: the chunks are never asked for.
        let copied = |name, kind, stored: Stored| RawSection {
            name,
            kind,
            rows: stored.entry().rows,
            chunk: Box::new(|_| Vec::new()),
            stored: Some(stored),
        };
        return Ok((
            copied(offsets_name, ElemKind::U64, offsets),
            copied(bytes_name, ElemKind::U8, bytes),
        ));
    }
    // Offset value at the first element of each offsets chunk.
    let mut off_starts: Vec<u64> = Vec::new();
    // Name index and byte within it at the start of each bytes chunk.
    let mut byte_starts: Vec<(u32, usize)> = Vec::new();
    let mut total: u64 = 0;
    for k in 0..=len {
        if (k as usize).is_multiple_of(CHUNK) {
            off_starts.push(total);
        }
        if k < len {
            let l = text(names, k).len() as u64;
            let end = total.checked_add(l).ok_or_else(too_big)?;
            while (byte_starts.len() as u64) * (CHUNK as u64) < end {
                let at = (byte_starts.len() as u64) * (CHUNK as u64) - total;
                byte_starts.push((k, usize::try_from(at).map_err(|_| too_big())?));
            }
            total = end;
            if (k as usize + 1).is_multiple_of(CHUNK) || k + 1 == len {
                names.let_go(k as usize / CHUNK);
            }
        }
    }
    let offsets = RawSection {
        stored: names.stored(offsets_name),
        name: offsets_name,
        kind: ElemKind::U64,
        rows: u64::from(len) + 1,
        chunk: Box::new(move |i| {
            let Some(&start) = off_starts.get(i) else {
                return Vec::new();
            };
            let first = i * CHUNK;
            let last = (first + CHUNK).min(len as usize + 1);
            let mut run = start;
            let mut out = Vec::with_capacity((last - first) * 8);
            for k in first..last {
                out.extend_from_slice(&run.to_le_bytes());
                if let Ok(k) = u32::try_from(k)
                    && k < len
                {
                    run += text(names, k).len() as u64;
                }
            }
            names.let_go(i);
            out
        }),
    };
    let bytes = RawSection {
        stored: names.stored(bytes_name),
        name: bytes_name,
        kind: ElemKind::U8,
        rows: total,
        chunk: Box::new(move |i| {
            let Some(&(mut k, mut skip)) = byte_starts.get(i) else {
                return Vec::new();
            };
            let mut out = Vec::with_capacity(CHUNK);
            let from = k as usize / CHUNK;
            while out.len() < CHUNK && k < len {
                let rest = &text(names, k)[skip..];
                let take = rest.len().min(CHUNK - out.len());
                out.extend_from_slice(&rest[..take]);
                k += 1;
                skip = 0;
            }
            // The chunks of names before the last one read are done with: the chunks of bytes
            // are asked for in order.
            let to = if k == len {
                (len as usize).div_ceil(CHUNK)
            } else {
                k.saturating_sub(1) as usize / CHUNK
            };
            for c in from..to {
                names.let_go(c);
            }
            out
        }),
    };
    Ok((offsets, bytes))
}

/// The bytes of string `k`, read from where they are stored when the chunk was not read.
fn text(names: &Column<Arc<str>>, k: u32) -> &[u8] {
    names.peek(k).unwrap_or_else(|| names.get(k).as_bytes())
}

/// A string pool is `<p>.offsets` plus `<p>.bytes` with the same prefix `<p>`, so the row
/// limit by suffix applies to it.
pub(crate) fn check_pool_names(offsets: &str, bytes: &str) -> Result<(), CheckpointError> {
    match (offsets.rsplit_once('.'), bytes.rsplit_once('.')) {
        (Some((p, "offsets")), Some((q, "bytes"))) if p == q => Ok(()),
        _ => Err(bad(
            offsets,
            &format!("and {bytes} must be <p>.offsets and <p>.bytes with the same <p>"),
        )),
    }
}

pub(crate) fn bad(section: &str, what: &str) -> CheckpointError {
    CheckpointError::Malformed {
        what: format!("section {section} {what}"),
    }
}

/// The manifest must hold every section of [`SECTIONS`] with its kind. Every other section
/// must belong to an extension of `reg`, and an extension with any section in the file must
/// have all of them. Returns the extensions that are present.
fn check_sections(
    r: &Reader,
    reg: &SectionRegistry,
) -> Result<Vec<&'static ExtensionDef>, CheckpointError> {
    let have = &r.manifest().sections;
    let find = |name: &str| have.binary_search_by(|h| h.name.as_str().cmp(name));
    for s in SECTIONS {
        match find(s.name) {
            Err(_) => return Err(bad(s.name, "is missing")),
            Ok(i) if have[i].kind != s.kind => return Err(bad(s.name, "has the wrong kind")),
            Ok(_) => {}
        }
    }
    // The sections of an optional group are all there or none.
    for group in OPTIONAL_GROUPS {
        if group.iter().any(|s| find(s.name).is_ok()) {
            for s in *group {
                match find(s.name) {
                    Err(_) => return Err(bad(s.name, "is missing")),
                    Ok(i) if have[i].kind != s.kind => {
                        return Err(bad(s.name, "has the wrong kind"));
                    }
                    Ok(_) => {}
                }
            }
        }
    }
    let core = |name: &str| {
        SECTIONS.binary_search_by(|s| s.name.cmp(name)).is_ok()
            || OPTIONAL_GROUPS
                .iter()
                .any(|g| g.binary_search_by(|s| s.name.cmp(name)).is_ok())
    };
    for h in have {
        if !core(&h.name) && reg.owner(&h.name).is_none() {
            return Err(CheckpointError::UnknownSection {
                section: h.name.clone(),
            });
        }
    }
    let mut present = Vec::new();
    for def in reg.extensions() {
        if def.sections.iter().all(|s| find(s.name).is_err()) {
            continue;
        }
        for s in def.sections {
            match find(s.name) {
                Err(_) => return Err(bad(s.name, "is missing")),
                Ok(i) if have[i].kind != s.kind => return Err(bad(s.name, "has the wrong kind")),
                Ok(_) => {}
            }
        }
        present.push(*def);
    }
    Ok(present)
}

/// Reads a whole column of `P` elements, converting each one. `None` from `f` means the
/// value is not allowed.
pub(crate) fn load<P: Pod, T, F>(
    r: &Reader,
    section: &str,
    f: F,
) -> Result<Column<T>, CheckpointError>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(P) -> Option<T> + Send + Sync + 'static,
{
    let n = u32::try_from(r.chunk_count(section)?).map_err(|_| bad(section, "is too long"))?;
    // The chunks are checked in parallel; the error is the one of the first bad chunk.
    let checked: Vec<Result<(), CheckpointError>> = (0..n)
        .into_par_iter()
        .map(|i| {
            let ok = r.chunk_as::<P>(section, i)?.iter().all(|&p| f(p).is_some());
            if ok {
                Ok(())
            } else {
                Err(bad(section, "has a value that is not allowed"))
            }
        })
        .collect();
    checked.into_iter().collect::<Result<(), _>>()?;
    // One release per section: each one interrupts every thread of the process.
    r.release(section);
    let len = u32::try_from(r.rows(section)?).map_err(|_| bad(section, "is too long"))?;
    let source: Arc<dyn ChunkSource<T>> = Arc::new(SectionRows {
        r: r.clone(),
        section: section.to_owned(),
        f,
        p: PhantomData,
        read: std::sync::atomic::AtomicUsize::new(0),
    });
    Ok(Column::lazy(len, &source))
}

/// Splices the columns `$f` of table `$t` at chunk `$k` with those of `$tail`.
macro_rules! splice {
    ($t:expr, $tail:expr, $k:expr, [$($f:ident),*]) => {
        $( $t.$f = $t.$f.spliced($k, &$tail.$f); )*
    };
}

/// The leading chunks of a table that an earlier spill put on disk: the least of its columns.
macro_rules! lead {
    ($t:expr, [$($f:ident),*]) => {
        // A spilled last chunk that is not full is written again with the rows after it.
        [$( $t.$f.lazy_lead() ),*]
            .into_iter()
            .min()
            .unwrap_or(0)
            .min(($t.len() / CHUNK_ROWS) as usize)
    };
}

/// The large tables a long read moves out of memory as it goes, by section prefix, each with
/// the leading chunks an earlier spill put on disk.
fn spilled_leads(d: &Design) -> [(&'static str, usize); 5] {
    [
        (
            "insts.",
            lead!(
                d.insts,
                [
                    name, parent, master, alive, x, y, orient, status, group, dp_region, origin,
                    keep, scope
                ]
            ),
        ),
        (
            "nets.",
            lead!(d.nets, [name, parent, alive, bit, constant, scope]),
        ),
        ("pins.", lead!(d.pins, [inst, port, net, alive, bit])),
        (
            "segs.",
            lead!(
                d.segs,
                [
                    net, layer, a, b, width, ext_a, ext_b, kind, status, shape, form, mask, alive
                ]
            ),
        ),
        (
            "vias.",
            lead!(
                d.vias,
                [net, via, at, orient, kind, status, shape, mask, alive]
            ),
        ),
    ]
}

/// The tables a spill read back.
type Tails = (
    InstTable,
    NetTable,
    PinTable,
    SegTable,
    crate::route_tables::ViaTable,
);

/// Puts the rows a spill wrote after the leading chunks `ks` of the tables of
/// [`spilled_leads`].
fn splice_tails(design: &mut Design, ks: [usize; 5], (insts, nets, pins, segs, vias): Tails) {
    let [ki, kn, kp, ks, kv] = ks;
    splice!(
        design.insts,
        insts,
        ki,
        [
            name, parent, master, alive, x, y, orient, status, group, dp_region, origin, keep,
            scope
        ]
    );
    splice!(
        design.nets,
        nets,
        kn,
        [name, parent, alive, bit, constant, scope]
    );
    splice!(design.pins, pins, kp, [inst, port, net, alive, bit]);
    splice!(
        design.segs,
        segs,
        ks,
        [
            net, layer, a, b, width, ext_a, ext_b, kind, status, shape, form, mask, alive
        ]
    );
    splice!(
        design.vias,
        vias,
        kv,
        [net, via, at, orient, kind, status, shape, mask, alive]
    );
}

/// Writes the large tables of `design` to a file in `scratch` and reads them back lazily, so
/// their rows stay on disk until they are used. The chunks an earlier spill put on disk stay
/// where they are: only the rows after them are written. `names` and `hwm` are those of the
/// database, as for a checkpoint. The derived pin links are kept as they are. On an error
/// the design is as it was.
pub(crate) fn spill(
    design: &mut Design,
    names: &mut Column<Arc<str>>,
    hwm: crate::HighWater,
    scratch: &std::path::Path,
) -> Result<(), CheckpointError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = scratch.join(format!("spill-{}-{n}.sckpt", std::process::id()));
    let d = &*design;
    let lead = spilled_leads(d);
    // The names after those an earlier spill put on disk, as a pool of their own.
    let kn = names.lazy_lead().min((names.len() / CHUNK_ROWS) as usize);
    let new_names = names.from_chunk(kn);
    let skip = |name: &str| {
        lead.iter()
            .find(|(p, _)| name.starts_with(p))
            .map(|&(_, k)| k)
    };
    let written = {
        let secs = design_sections_with(d, names, name_sections(&new_names)?)?;
        let tails: Vec<RawSection<'_>> = secs
            .into_iter()
            .filter_map(|s| {
                if s.name.starts_with("names.") {
                    return Some(s);
                }
                let k = skip(s.name)?;
                let first = k as u64 * u64::from(CHUNK_ROWS);
                let chunk = s.chunk;
                Some(RawSection {
                    name: s.name,
                    kind: s.kind,
                    rows: s.rows - first,
                    chunk: Box::new(move |i| chunk(i + k)),
                    stored: None,
                })
            })
            .collect();
        // The file is gone when the process ends: it need not reach the disk.
        super::writer::write_scratch_sections(&tails, hwm, &path)?
    };
    let r = Reader::open_owned(&written.file);
    // The mapping keeps the file; nothing else needs its name.
    let _ = std::fs::remove_file(&path);
    let r = r?;
    let size = Sizes {
        names: names.len(),
        modules: d.modules.len(),
        scopes: d.scopes.len(),
        insts: d.insts.len(),
        nets: d.nets.len(),
    };
    let insts = load_insts(&r, size)?.0;
    let nets = load_nets(&r, size)?.0;
    let pins = load_pins(&r, size)?.0;
    let segs = load_segs(&r)?;
    let vias = route::load_vias(&r)?;
    let k = |p: &str| skip(p).unwrap_or(0);
    let ks = [k("insts."), k("nets."), k("pins."), k("segs."), k("vias.")];
    splice_tails(design, ks, (insts, nets, pins, segs, vias));
    let spilled = load_names(&r)?;
    *names = names.spliced(kn, &spilled);
    // The names on disk are read where they are when a lookup confirms one: let the pages
    // those reads loaded go, so that they do not add up over a long read.
    for c in 0..kn {
        names.let_go(c);
    }
    Ok(())
}

/// Runs `f` for chunks `0..n` in parallel; the error is the one of the first chunk that
/// fails.
pub(crate) fn each_chunk<E: Send>(
    n: usize,
    f: impl Fn(usize) -> Result<(), E> + Sync + Send,
) -> Result<(), E> {
    let done: Vec<Result<(), E>> = (0..n).into_par_iter().map(f).collect();
    done.into_iter().collect()
}

/// Reads a section into memory at once, for columns whose types cannot be shared between
/// threads.
pub(crate) fn load_now<P: Pod, T: Clone>(
    r: &Reader,
    section: &str,
    f: impl Fn(P) -> Option<T>,
) -> Result<Column<T>, CheckpointError> {
    let n = u32::try_from(r.chunk_count(section)?).map_err(|_| bad(section, "is too long"))?;
    let mut chunks = Vec::new();
    for i in 0..n {
        let raw = r.chunk_as::<P>(section, i)?;
        let mut out = Vec::with_capacity(raw.len());
        for &p in raw {
            out.push(f(p).ok_or_else(|| bad(section, "has a value that is not allowed"))?);
        }
        chunks.push(out);
    }
    r.release(section);
    Column::from_chunks(chunks).map_err(|_| bad(section, "has chunks of the wrong length"))
}

/// Reads a column stored as two sections of the same row count, row `i` of the column made of
/// rows `i` of both. As [`load`], the values are checked now and read when first used.
pub(crate) fn load_pair<P, Q, T, F>(
    r: &Reader,
    first: &str,
    second: &str,
    f: F,
) -> Result<Column<T>, CheckpointError>
where
    P: Pod,
    Q: Pod,
    T: Clone + Send + Sync + 'static,
    F: Fn(P, Q) -> Option<T> + Send + Sync + 'static,
{
    let count = r.chunk_count(first)?;
    if r.chunk_count(second)? != count || r.rows(first)? != r.rows(second)? {
        return Err(bad(second, &format!("has another row count than {first}")));
    }
    each_chunk(count, |i| {
        let i = u32::try_from(i).map_err(|_| bad(first, "is too long"))?;
        let (ps, qs) = (r.chunk_as::<P>(first, i)?, r.chunk_as::<Q>(second, i)?);
        if ps.iter().zip(qs).all(|(&p, &q)| f(p, q).is_some()) {
            Ok(())
        } else {
            Err(bad(first, "has a value that is not allowed"))
        }
    })?;
    r.release(first);
    r.release(second);
    let len = u32::try_from(r.rows(first)?).map_err(|_| bad(first, "is too long"))?;
    let source: Arc<dyn ChunkSource<T>> = Arc::new(SectionPair {
        a: SectionRows {
            r: r.clone(),
            section: first.to_owned(),
            f: Some::<P>,
            p: PhantomData,
            read: std::sync::atomic::AtomicUsize::new(0),
        },
        b: SectionRows {
            r: r.clone(),
            section: second.to_owned(),
            f: Some::<Q>,
            p: PhantomData,
            read: std::sync::atomic::AtomicUsize::new(0),
        },
        f,
    });
    Ok(Column::lazy(len, &source))
}

/// The rows of two sections of a checkpoint, zipped.
struct SectionPair<P, Q, F> {
    a: SectionRows<P, fn(P) -> Option<P>>,
    b: SectionRows<Q, fn(Q) -> Option<Q>>,
    f: F,
}

impl<P: Pod, Q: Pod, T, F> ChunkSource<T> for SectionPair<P, Q, F>
where
    F: Fn(P, Q) -> Option<T> + Send + Sync,
{
    #[allow(
        clippy::expect_used,
        reason = "the values were checked when the column was opened"
    )]
    fn rows(&self, i: usize) -> Vec<T> {
        let (a, b) = (self.a.rows(i), self.b.rows(i));
        a.into_iter()
            .zip(b)
            .map(|(p, q)| {
                (self.f)(p, q).expect("the values were checked when the column was opened")
            })
            .collect()
    }

    fn bytes(&self, i: usize, section: &str) -> Option<Vec<u8>> {
        self.a
            .bytes(i, section)
            .or_else(|| self.b.bytes(i, section))
    }

    fn stored(&self, section: &str, len: u32) -> Option<Stored> {
        self.a
            .stored(section, len)
            .or_else(|| self.b.stored(section, len))
    }

    fn stored_chunks(&self, section: &str) -> Option<Stored> {
        self.a
            .stored_chunks(section)
            .or_else(|| self.b.stored_chunks(section))
    }
}

/// The rows of a checkpoint section, read a chunk at a time when a lazily read column first
/// uses them. The values were checked when the column was opened.
struct SectionRows<P, F> {
    r: Reader,
    section: String,
    f: F,
    p: PhantomData<fn() -> P>,
    /// The chunks read so far.
    read: std::sync::atomic::AtomicUsize,
}

impl<P: Pod, T, F> ChunkSource<T> for SectionRows<P, F>
where
    F: Fn(P) -> Option<T> + Send + Sync,
{
    #[allow(
        clippy::expect_used,
        reason = "the chunk was verified and its values checked when the column was opened, \
                  and the mapped file cannot change"
    )]
    fn rows(&self, i: usize) -> Vec<T> {
        let at = u32::try_from(i).expect("a column has fewer than 2^32 chunks");
        let raw = self
            .r
            .chunk_as::<P>(&self.section, at)
            .expect("the chunk was verified when the column was opened");
        let rows = raw
            .iter()
            .map(|&p| (self.f)(p).expect("the values were checked when the column was opened"))
            .collect();
        self.let_go(i);
        rows
    }

    fn stored_chunks(&self, section: &str) -> Option<Stored> {
        (section == self.section)
            .then(|| self.r.stored(section))
            .flatten()
    }

    fn stored(&self, section: &str, len: u32) -> Option<Stored> {
        let whole = self
            .r
            .rows(&self.section)
            .is_ok_and(|n| n == u64::from(len));
        (section == self.section && whole)
            .then(|| self.r.stored(section))
            .flatten()
    }

    fn bytes(&self, i: usize, section: &str) -> Option<Vec<u8>> {
        if section != self.section {
            return None;
        }
        let bytes = self.r.chunk(section, u32::try_from(i).ok()?).ok()?.to_vec();
        self.let_go(i);
        Some(bytes)
    }
}

impl<P, F> SectionRows<P, F> {
    /// Lets the pages of the section go after its last chunk is read, and after every
    /// [`SectionRows::RUN`] chunks read: one release per chunk would interrupt every thread of
    /// the process each time, and one per section would let a pass on many threads hold all
    /// of it. The chunk before the last lets them go too: a spill writes a last chunk that is
    /// not full again with the rows after it, so a pass over the column never reads that chunk
    /// of the earlier file.
    fn let_go(&self, i: usize) {
        let read = self
            .read
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        if read.is_multiple_of(Self::RUN)
            || self.r.chunk_count(&self.section).is_ok_and(|n| i + 2 >= n)
        {
            self.r.release(&self.section);
        }
    }

    /// The chunks read between two releases of the section.
    const RUN: usize = 64;
}

fn flag(v: u8) -> Option<bool> {
    match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// The common length of the named columns, which must all agree.
pub(crate) fn table_len(cols: &[(&str, u32)]) -> Result<u32, CheckpointError> {
    let (first, len) = cols[0];
    for &(name, l) in &cols[1..] {
        if l != len {
            return Err(bad(name, &format!("has {l} rows, {first} has {len}")));
        }
    }
    Ok(len)
}

fn below(v: u32, limit: u32) -> Option<u32> {
    (v < limit).then_some(v)
}

/// Reads `names.offsets` and `names.bytes`.
fn load_names(r: &Reader) -> Result<Column<Arc<str>>, CheckpointError> {
    load_strings(r, "names.offsets", "names.bytes")
}

/// Reads a string pool: an offsets section and a bytes section. The strings are checked now
/// and read when they are first used.
pub(crate) fn load_strings(
    r: &Reader,
    offsets_name: &str,
    bytes_name: &str,
) -> Result<Column<Arc<str>>, CheckpointError> {
    let pool = Pool::open(r, offsets_name, bytes_name)?;
    let len = pool.len;
    let source: Arc<dyn ChunkSource<Arc<str>>> = Arc::new(pool);
    Ok(Column::lazy(len, &source))
}

/// A string pool of an open checkpoint, checked: an offsets section and a bytes section.
pub(crate) struct Pool {
    r: Reader,
    offsets: String,
    bytes: String,
    len: u32,
    /// Where the two sections are in the file, found once: a name of a large design is
    /// looked at many million times.
    offsets_at: std::ops::Range<usize>,
    bytes_at: std::ops::Range<usize>,
}

impl Pool {
    /// Opens and checks the pool.
    pub(crate) fn open(
        r: &Reader,
        offsets_name: &str,
        bytes_name: &str,
    ) -> Result<Pool, CheckpointError> {
        check_pool_names(offsets_name, bytes_name)?;
        let count = u32::try_from(r.chunk_count(offsets_name)?)
            .map_err(|_| bad(offsets_name, "is too long"))?;
        let total = r.rows(bytes_name)?;
        // The pool of a large design is gigabytes: the pages of each part are let go once it
        // is checked, so the check never holds the whole of it.
        r.verify_and_release(offsets_name)?;
        r.verify_and_release(bytes_name)?;
        let text = r.span(bytes_name, 0, total)?;
        let per_chunk = u64::from(CHUNK_ROWS) * size_of::<u64>() as u64;
        check_pool(
            count,
            text,
            |i| r.chunk_as::<u64>(offsets_name, i),
            |i, strings| {
                let at = u64::from(i) * per_chunk;
                r.release_bytes(offsets_name, at, at + per_chunk);
                r.release_bytes(bytes_name, strings.start, strings.end);
            },
        )
        .map_err(|(offsets, what)| bad(if offsets { offsets_name } else { bytes_name }, what))?;
        r.release(offsets_name);
        r.release(bytes_name);
        let rows = r.rows(offsets_name)?.saturating_sub(1);
        Ok(Pool {
            r: r.clone(),
            offsets: offsets_name.to_owned(),
            bytes: bytes_name.to_owned(),
            len: u32::try_from(rows).map_err(|_| bad(offsets_name, "is too long"))?,
            offsets_at: r.verified_range(offsets_name)?,
            bytes_at: r.verified_range(bytes_name)?,
        })
    }

    /// String `k`, as stored.
    #[allow(
        clippy::expect_used,
        reason = "the pool was checked when it was opened, and the mapped file cannot change"
    )]
    pub(crate) fn get(&self, k: u32) -> &str {
        let at = |o: u64| self.bytes_at.start + usize::try_from(o).unwrap_or(usize::MAX);
        let text = self
            .r
            .file()
            .get(at(self.offset(k))..at(self.offset(k + 1)))
            .expect("the bytes were checked when the pool was opened");
        std::str::from_utf8(text).expect("the strings were checked when the pool was opened")
    }

    /// Where string `k` starts in the bytes; string `len` is the end of the last.
    #[allow(
        clippy::expect_used,
        reason = "the pool was checked when it was opened, and the mapped file cannot change"
    )]
    fn offset(&self, k: u32) -> u64 {
        let at = self.offsets_at.start + k as usize * 8;
        let raw = self
            .r
            .file()
            .get(at..at + 8)
            .and_then(|b| <[u8; 8]>::try_from(b).ok())
            .expect("the offsets were checked when the pool was opened");
        u64::from_le_bytes(raw)
    }
}

impl ChunkSource<Arc<str>> for Pool {
    fn rows(&self, i: usize) -> Vec<Arc<str>> {
        let first = u32::try_from(i * CHUNK).unwrap_or(u32::MAX).min(self.len);
        let last = first.saturating_add(CHUNK_ROWS).min(self.len);
        (first..last).map(|k| Arc::from(self.get(k))).collect()
    }

    fn bytes(&self, _: usize, _: &str) -> Option<Vec<u8>> {
        None
    }

    fn stored(&self, section: &str, len: u32) -> Option<Stored> {
        let ours = section == self.offsets || section == self.bytes;
        (ours && len == self.len)
            .then(|| self.r.stored(section))
            .flatten()
    }

    fn peek(&self, i: usize, row: usize) -> Option<&[u8]> {
        let k = u32::try_from(i * CHUNK + row).ok()?;
        (k < self.len).then(|| self.get(k).as_bytes())
    }

    fn let_go(&self, i: usize) {
        self.let_go_run(i..i + 1);
    }

    fn let_go_run(&self, run: std::ops::Range<usize>) {
        let at = |i: usize| u32::try_from(i * CHUNK).unwrap_or(u32::MAX).min(self.len);
        let (first, last) = (at(run.start), at(run.end));
        if first < last {
            self.r
                .release_bytes(&self.bytes, self.offset(first), self.offset(last));
            let size = std::mem::size_of::<u64>() as u64;
            self.r.release_bytes(
                &self.offsets,
                u64::from(first) * size,
                u64::from(last) * size,
            );
        }
    }
}

/// Checks the `count` chunks of offsets of a string pool, `chunk(i)` each, against its bytes
/// `text`: they start at 0, end at the byte count, never decrease, and every string is text.
/// The offsets are read twice in order; `done(i, strings)` is told when chunk `i` and the
/// bytes `strings` of the strings that end in it are checked for the last time. The error
/// says whether the offsets (`true`) or the bytes are at fault, and what is wrong.
fn check_pool<'a>(
    count: u32,
    text: &[u8],
    mut chunk: impl FnMut(u32) -> Result<&'a [u64], CheckpointError>,
    mut done: impl FnMut(u32, std::ops::Range<u64>),
) -> Result<(), (bool, &'static str)> {
    let fault = |_| (true, "cannot be read");
    let (mut first, mut last, mut decreases) = (None, None, false);
    for i in 0..count {
        for &o in chunk(i).map_err(fault)? {
            decreases |= last.is_some_and(|l| o < l);
            first.get_or_insert(o);
            last = Some(o);
        }
    }
    if first != Some(0) {
        return Err((true, "does not start at 0"));
    }
    if last != Some(text.len() as u64) {
        return Err((true, "does not end at the byte count"));
    }
    if decreases {
        return Err((true, "decreases"));
    }
    // The whole is text and each offset is at a character boundary exactly when every run
    // of strings between two offsets is text and each offset in it is at a boundary of it.
    let mut from = 0u64;
    for i in 0..count {
        let offsets = chunk(i).map_err(fault)?;
        let to = offsets.last().copied().unwrap_or(from);
        let at = |o: u64| usize::try_from(o).map_err(|_| (true, "is too large"));
        let run = text.get(at(from)?..at(to)?).ok_or((true, "is too large"))?;
        let run = std::str::from_utf8(run).map_err(|_| (false, "is not UTF-8"))?;
        for &o in offsets {
            if !run.is_char_boundary(at(o - from)?) {
                return Err((false, "is not UTF-8"));
            }
        }
        done(i, from..to);
        from = to;
    }
    Ok(())
}

/// Each high-water mark must reach the row count of its table.
fn check_high_water(marks: &[(&str, u32, u32)]) -> Result<(), CheckpointError> {
    for &(section, rows, high) in marks {
        if high < rows {
            return Err(CheckpointError::Malformed {
                what: format!("{section} is {high}, below the row count {rows}"),
            });
        }
    }
    Ok(())
}

/// Reads `constraints.bytes`. The bytes must decode to exactly one value with finite
/// numbers and file indices of files it lists.
fn load_constraints(r: &Reader) -> Result<Arc<Constraints>, CheckpointError> {
    let col = load(r, "constraints.bytes", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let mut c = Constraints::from_bytes(&bytes).map_err(|e| bad("constraints.bytes", &e))?;
    if r.manifest()
        .sections
        .iter()
        .any(|s| s.name == "constraints.modes")
    {
        let col = load(r, "constraints.modes", Some::<u8>)?;
        let modes: Vec<u8> = col.iter().copied().collect();
        c.set_modes_bytes(&modes)
            .map_err(|e| bad("constraints.modes", &e))?;
    }
    Ok(Arc::new(c))
}

/// Reads the scenarios from the `scenario.*` sections when the file has them. They are
/// checked as `Txn::set_scenarios` checks them, against the corners and the constraints.
fn load_scenarios(
    r: &Reader,
    names: &Column<Arc<str>>,
    corners: &[Corner],
    constraints: &Constraints,
) -> Result<Vec<ScenarioDef>, CheckpointError> {
    if !r
        .manifest()
        .sections
        .iter()
        .any(|s| s.name.starts_with("scenario."))
    {
        return Ok(Vec::new());
    }
    let nn = names.len();
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn));
    let (name, corner, mode) = (
        id("scenario.name")?,
        id("scenario.corner")?,
        id("scenario.mode")?,
    );
    let checks = load(r, "scenario.checks", move |v: u8| {
        (1..=3).contains(&v).then_some(v)
    })?;
    if name.is_empty() {
        return Err(bad("scenario.name", "has no rows"));
    }
    if corner.len() != name.len() || mode.len() != name.len() || checks.len() != name.len() {
        return Err(bad(
            "scenario.name",
            "and the other scenario sections do not have the same number of rows",
        ));
    }
    let defs: Vec<ScenarioDef> = (0..name.len())
        .map(|i| ScenarioDef {
            name: crate::db::name_at(names, *name.get(i)).to_string(),
            corner: crate::db::name_at(names, *corner.get(i)).to_string(),
            mode: crate::db::name_at(names, *mode.get(i)).to_string(),
            setup: *checks.get(i) & 1 != 0,
            hold: *checks.get(i) & 2 != 0,
        })
        .collect();
    crate::scenarios::check(&defs, corners, constraints)
        .map_err(|e| bad("scenario.name", &e.to_string()))?;
    Ok(defs)
}

/// Reads the RC networks from `para.record` when the file has it, and checks them against the
/// design as `Txn::set_parasitics` checks them.
fn load_parasitics(
    r: &Reader,
    d: &Design,
) -> Result<Vec<Arc<crate::parasitics::Parasitics>>, CheckpointError> {
    if !r
        .manifest()
        .sections
        .iter()
        .any(|s| s.name == "para.record")
    {
        return Ok(Vec::new());
    }
    let col = load(r, "para.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    crate::parasitics::from_bytes(&bytes, d).map_err(|e| bad("para.record", &e))
}

/// Reopens the library files of rows `from..to` of `paths` and checks each digest against
/// `digests` (32 bytes per path row).
fn reopen(
    names: &Column<Arc<str>>,
    paths: &Column<u32>,
    digests: &Column<u8>,
    from: u32,
    to: u32,
) -> Result<Vec<LoadedLib>, CheckpointError> {
    let mut libs = Vec::new();
    for i in from..to {
        let path = crate::db::name_at(names, *paths.get(i));
        let mut expected = [0u8; 32];
        for (b, k) in expected.iter_mut().zip(32 * i..) {
            *b = *digests.get(k);
        }
        let fail = |found| CheckpointError::Library {
            path: path.to_owned(),
            expected,
            found,
        };
        let (file, digest) = open_lib(path).map_err(|_| fail(None))?;
        if digest != expected {
            return Err(fail(Some(digest)));
        }
        libs.push(finish_lib(path, file, digest).map_err(|_| fail(None))?);
    }
    Ok(libs)
}

/// Reads the corners: corner 0 from `libs`, and the others from the `corner.*` sections when
/// the file has them. Each file is reopened and its digest checked, and the cells are matched
/// to those of corner 0 again.
fn load_corners(
    r: &Reader,
    names: &Column<Arc<str>>,
    libs: Option<&Arc<LibSet>>,
) -> Result<Vec<Corner>, CheckpointError> {
    let present = r
        .manifest()
        .sections
        .iter()
        .any(|s| s.name.starts_with("corner."));
    let Some(base) = libs else {
        return if present {
            Err(bad(
                "corner.name",
                "has corners but the design has no library set",
            ))
        } else {
            Ok(Vec::new())
        };
    };
    let mut out = vec![Corner::base(base)];
    if !present {
        return Ok(out);
    }
    let nn = names.len();
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn));
    let (cn, rc, paths) = (id("corner.name")?, id("corner.rc")?, id("corner.path")?);
    let counts = load(r, "corner.lib_count", Some::<u32>)?;
    let digests = load(r, "corner.digest", Some::<u8>)?;
    if cn.is_empty() {
        return Err(bad("corner.name", "has no rows"));
    }
    if rc.len() != cn.len() || counts.len() != cn.len() {
        return Err(bad(
            "corner.rc",
            "and corner.lib_count do not have one row per corner",
        ));
    }
    if u64::from(digests.len()) != 32 * u64::from(paths.len()) {
        return Err(bad("corner.digest", "does not have 32 rows per library"));
    }
    let mut next = 0u32;
    for k in 0..cn.len() {
        let count = *counts.get(k);
        let end = next
            .checked_add(count)
            .filter(|e| *e <= paths.len() && count > 0)
            .ok_or_else(|| bad("corner.lib_count", "does not match corner.path"))?;
        let name = crate::db::name_at(names, *cn.get(k));
        if out.iter().any(|c| c.name == name) {
            return Err(bad("corner.name", "repeats a corner name"));
        }
        let libs = reopen(names, &paths, &digests, next, end)?;
        next = end;
        let set = LibSet::from_libraries(name, libs)
            .map_err(|e| bad("corner.path", &format!("does not make a library set: {e}")))?;
        let (map, diags) = match_cells(base, &set, name);
        if let Some(d) = diags
            .iter()
            .find(|d| d.severity() == craft_api::diag::Severity::Error)
        {
            return Err(bad(
                "corner.path",
                &format!("does not match corner 0: {}", d.message),
            ));
        }
        out.push(Corner {
            name: name.to_owned(),
            rc: crate::db::name_at(names, *rc.get(k)).to_string(),
            libs: Arc::new(set),
            map,
        });
    }
    if next != paths.len() {
        return Err(bad("corner.lib_count", "does not match corner.path"));
    }
    Ok(out)
}

/// Reads the library set sections, reopens each library file and checks its digest.
///
/// A file that cannot be read or decoded, or has another digest, gives
/// [`CheckpointError::Library`]. Paths are opened as recorded.
fn load_libs(r: &Reader, names: &Column<Arc<str>>) -> Result<Option<Arc<LibSet>>, CheckpointError> {
    let nn = names.len();
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn));
    let corner = id("libset.corner")?;
    let paths = id("libset.path")?;
    let digests = load(r, "libset.digest", Some::<u8>)?;
    match corner.len() {
        0 => {
            if !paths.is_empty() || !digests.is_empty() {
                return Err(bad(
                    "libset.path",
                    "has libraries but libset.corner has no row",
                ));
            }
            return Ok(None);
        }
        1 => {}
        _ => return Err(bad("libset.corner", "does not have 0 or 1 rows")),
    }
    if paths.is_empty() {
        return Err(bad("libset.path", "has no rows for a library set"));
    }
    if u64::from(digests.len()) != 32 * u64::from(paths.len()) {
        return Err(bad("libset.digest", "does not have 32 rows per library"));
    }
    let libs = reopen(names, &paths, &digests, 0, paths.len())?;
    let set = LibSet::from_libraries(crate::db::name_at(names, *corner.get(0)), libs)
        .map_err(|e| bad("libset.path", &format!("does not make a library set: {e}")))?;
    Ok(Some(Arc::new(set)))
}

/// Row counts used to range-check references.
#[derive(Copy, Clone)]
struct Sizes {
    names: u32,
    modules: u32,
    scopes: u32,
    insts: u32,
    nets: u32,
}

/// The ports, buses and top module of a checkpoint.
struct Logic {
    ports: PortTable,
    buses: BusTable,
    top: Option<ModuleId>,
}

/// Reads the port, bus and top sections.
fn load_logic(r: &Reader, size: Sizes) -> Result<Logic, CheckpointError> {
    let Sizes {
        names: nn,
        modules: ml,
        nets: nl,
        ..
    } = size;
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let module = |section: &str| load(r, section, move |v: u32| below(v, ml).map(ModuleId::new));
    let ports = PortTable {
        module: module("ports.module")?,
        name: id("ports.name")?,
        bit: load(r, "ports.bit", Some::<i32>)?,
        dir: load(r, "ports.dir", dir_from_code)?,
        net: load(r, "ports.net", move |v: u32| match v {
            u32::MAX => Some(v),
            v => below(v, nl),
        })?,
        alive: alive("ports.alive")?,
    };
    table_len(&[
        ("ports.module", ports.module.len()),
        ("ports.name", ports.name.len()),
        ("ports.bit", ports.bit.len()),
        ("ports.dir", ports.dir.len()),
        ("ports.net", ports.net.len()),
        ("ports.alive", ports.alive.len()),
    ])?;
    let buses = BusTable {
        module: module("buses.module")?,
        name: id("buses.name")?,
        msb: load(r, "buses.msb", Some::<i32>)?,
        lsb: load(r, "buses.lsb", Some::<i32>)?,
        kind: load(r, "buses.kind", bus_kind_from_code)?,
        alive: alive("buses.alive")?,
    };
    table_len(&[
        ("buses.module", buses.module.len()),
        ("buses.name", buses.name.len()),
        ("buses.msb", buses.msb.len()),
        ("buses.lsb", buses.lsb.len()),
        ("buses.kind", buses.kind.len()),
        ("buses.alive", buses.alive.len()),
    ])?;
    let top = load(r, "design.top", move |v: u32| match v {
        u32::MAX => Some(None),
        v => below(v, ml).map(|m| Some(ModuleId::new(m))),
    })?;
    if top.len() != 1 {
        return Err(bad("design.top", "does not have exactly one row"));
    }
    Ok(Logic {
        ports,
        buses,
        top: *top.get(0),
    })
}

/// Reads the scopes sections. The range of each value is checked here; the tree (parents, names,
/// paths) is checked by [`check_scope_refs`] once the name text is at hand.
fn load_scopes(r: &Reader, nn: u32, ml: u32) -> Result<ScopeTable, CheckpointError> {
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn).map(NameId::new));
    let name = id("scopes.name")?;
    let n = name.len();
    let t = ScopeTable {
        name,
        path: id("scopes.path")?,
        owner: load(r, "scopes.owner", move |v: u32| {
            (v < ml || v == u32::MAX).then(|| ModuleId::new(v))
        })?,
        parent: load(r, "scopes.parent", move |v: u32| Some(ScopeId::new(v)))?,
        module: id("scopes.module")?,
        def: id("scopes.def")?,
        state: load(r, "scopes.state", move |v: u8| match v {
            0 => Some(ScopeState::Dissolved),
            1 => Some(ScopeState::Kept),
            _ => None,
        })?,
        before_cells: load(r, "scopes.before_cells", Some::<u32>)?,
        seq: load(r, "scopes.seq", Some::<u32>)?,
    };
    table_len(&[
        ("scopes.name", n),
        ("scopes.path", t.path.len()),
        ("scopes.owner", t.owner.len()),
        ("scopes.parent", t.parent.len()),
        ("scopes.module", t.module.len()),
        ("scopes.def", t.def.len()),
        ("scopes.state", t.state.len()),
        ("scopes.before_cells", t.before_cells.len()),
        ("scopes.seq", t.seq.len()),
    ])?;
    Ok(t)
}

/// The tree of scopes: a parent has the owner of its child, a name is a path of one or more non-empty segments, a path
/// is the path of the parent and the name joined, and no module has two scopes of one path.
/// An object lies in a scope of its own module, and a constant net lies in none.
fn check_scope_refs(d: &Design) -> Result<(), CheckpointError> {
    use craft_core::hier_name;
    let t = &d.scopes;
    let mut seen: std::collections::BTreeSet<(u32, u32)> = std::collections::BTreeSet::new();
    for i in 0..t.len() {
        let id = ScopeId::new(i + 1);
        let name = d.name(*t.name.get(i));
        if hier_name::HierPath::parse(hier_name::Form::Flat, name).map_or(true, |p| p.is_root()) {
            return Err(bad(
                "scopes.name",
                &format!("row {i} is empty or has an empty level"),
            ));
        }
        let parent = *t.parent.get(i);
        // Scope k has a parent of a smaller number: the parent of row i is at most i.
        if parent.raw() > i {
            return Err(bad(
                "scopes.parent",
                &format!("row {i} has a parent that does not come before it"),
            ));
        }
        let parent_path = match t.path_of(parent) {
            Some(p) => d.name(p),
            None => "",
        };
        if !parent.is_root() && t.owner_of(parent) != t.owner_of(id) {
            return Err(bad(
                "scopes.parent",
                &format!("row {i} has a parent of another module"),
            ));
        }
        if d.name(*t.path.get(i)) != hier_name::object(parent_path, name) {
            return Err(bad(
                "scopes.path",
                &format!("row {i} is not the path of its parent and its name"),
            ));
        }
        if !seen.insert((t.owner.get(i).raw(), t.path.get(i).raw())) {
            return Err(bad(
                "scopes.path",
                &format!("row {i} repeats the path of a scope of its module"),
            ));
        }
    }
    let n = &d.insts;
    each_chunk(n.alive.chunk_count(), |k| {
        let (scope, alive, parent) = (
            n.scope.cold_chunk(k),
            n.alive.cold_chunk(k),
            n.parent.cold_chunk(k),
        );
        for j in 0..alive.len() {
            if alive[j] && !scope[j].is_root() && t.owner_of(scope[j]) != Some(parent[j]) {
                let i = Column::<bool>::row_of(k, j);
                return Err(bad(
                    "insts.scope",
                    &format!("row {i} names a scope of another module"),
                ));
            }
        }
        Ok(())
    })?;
    let n = &d.nets;
    each_chunk(n.alive.chunk_count(), |k| {
        let (scope, alive) = (n.scope.cold_chunk(k), n.alive.cold_chunk(k));
        if (0..alive.len()).all(|j| !alive[j] || scope[j].is_root()) {
            return Ok(());
        }
        let (parent, name) = (n.parent.cold_chunk(k), n.name.cold_chunk(k));
        for j in (0..alive.len()).filter(|&j| alive[j] && !scope[j].is_root()) {
            let i = Column::<bool>::row_of(k, j);
            if t.owner_of(scope[j]) != Some(parent[j]) {
                return Err(bad(
                    "nets.scope",
                    &format!("row {i} names a scope of another module"),
                ));
            }
            let name = d.name(name[j]);
            if name == "<const0>" || name == "<const1>" {
                return Err(bad(
                    "nets.scope",
                    &format!("row {i} is a constant net in a scope"),
                ));
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// Reads the insts sections and returns the table with its row count.
fn load_insts(r: &Reader, size: Sizes) -> Result<(InstTable, u32), CheckpointError> {
    let Sizes {
        names: nn,
        modules: ml,
        scopes: sl,
        ..
    } = size;
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let module = |section: &str| load(r, section, move |v: u32| below(v, ml).map(ModuleId::new));
    let insts = InstTable {
        name: id("insts.name")?,
        parent: module("insts.parent")?,
        master: load(r, "insts.master", move |v: [u32; 2]| match v {
            [0, c] => Some(MasterRef::LibCell(LibCellId::new(c))),
            [1, m] => below(m, ml).map(|m| MasterRef::Module(ModuleId::new(m))),
            _ => None,
        })?,
        alive: alive("insts.alive")?,
        x: load(r, "insts.x", Some::<i32>)?,
        y: load(r, "insts.y", Some::<i32>)?,
        orient: load(r, "insts.orient", orient_from_code)?,
        status: load(r, "insts.status", status_from_code)?,
        last_pin: Column::new(),
        group: load(r, "insts.group", Some::<u32>)?,
        dp_region: load(r, "insts.dp_region", move |v: u32| match v {
            u32::MAX => Some(None),
            v => Some(Some(DpRegionId::new(v))),
        })?,
        origin: load(r, "insts.origin", inst_origin_from_code)?,
        keep: load(r, "insts.keep", flag)?,
        scope: load(r, "insts.scope", move |v: u32| {
            (v <= sl).then(|| ScopeId::new(v))
        })?,
    };
    let len = table_len(&[
        ("insts.name", insts.name.len()),
        ("insts.parent", insts.parent.len()),
        ("insts.master", insts.master.len()),
        ("insts.alive", insts.alive.len()),
        ("insts.x", insts.x.len()),
        ("insts.y", insts.y.len()),
        ("insts.orient", insts.orient.len()),
        ("insts.status", insts.status.len()),
        ("insts.group", insts.group.len()),
        ("insts.dp_region", insts.dp_region.len()),
        ("insts.origin", insts.origin.len()),
        ("insts.keep", insts.keep.len()),
        ("insts.scope", insts.scope.len()),
    ])?;
    check_unplaced_insts(&insts)?;
    Ok((insts, len))
}

/// `DB0106` for an unplaced instance, live or not, that stores a location or an orientation:
/// the one stored value is (0, 0) with `N`.
fn check_unplaced_insts(t: &InstTable) -> Result<(), CheckpointError> {
    each_chunk(t.status.chunk_count(), |k| {
        let status = t.status.cold_chunk(k);
        if !status.contains(&PlaceStatus::Unplaced) {
            return Ok(());
        }
        let (x, y, orient) = (t.x.cold_chunk(k), t.y.cold_chunk(k), t.orient.cold_chunk(k));
        for j in (0..status.len()).filter(|&j| status[j] == PlaceStatus::Unplaced) {
            for (name, ok) in [
                ("insts.x", x[j] == 0),
                ("insts.y", y[j] == 0),
                ("insts.orient", orient[j] == Orient::N),
            ] {
                if !ok {
                    let i = Column::<bool>::row_of(k, j);
                    return Err(bad(
                        name,
                        &format!("row {i} is unplaced but stores a location"),
                    ));
                }
            }
        }
        Ok(())
    })
}

/// `DB0106` for an unplaced I/O pin, live or not, that stores a location or an orientation.
fn check_unplaced_io_pins(t: &IoPinTable) -> Result<(), CheckpointError> {
    for i in 0..t.status.len() {
        if *t.status.get(i) != PlaceStatus::Unplaced {
            continue;
        }
        if *t.at.get(i) != Point::default() {
            return Err(bad(
                "iopins.at",
                &format!("row {i} is unplaced but stores a location"),
            ));
        }
        if *t.orient.get(i) != Orient::N {
            return Err(bad(
                "iopins.orient",
                &format!("row {i} is unplaced but stores an orientation"),
            ));
        }
    }
    Ok(())
}

/// `DB0106` for a row of one site, live or not, that stores a step.
fn check_one_site_rows(t: &RowTable) -> Result<(), CheckpointError> {
    for i in 0..t.count.len() {
        if *t.count.get(i) == 1 && *t.step.get(i) != Point::default() {
            return Err(bad(
                "rows.step",
                &format!("row {i} has one site but stores a step"),
            ));
        }
    }
    Ok(())
}

/// Reads the nets sections and returns the table with its row count.
fn load_nets(r: &Reader, size: Sizes) -> Result<(NetTable, u32), CheckpointError> {
    let Sizes {
        names: nn,
        modules: ml,
        scopes: sl,
        ..
    } = size;
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let module = |section: &str| load(r, section, move |v: u32| below(v, ml).map(ModuleId::new));
    let nets = NetTable {
        name: id("nets.name")?,
        parent: module("nets.parent")?,
        alive: alive("nets.alive")?,
        bit: load(r, "nets.bit", Some::<i32>)?,
        constant: load(r, "nets.constant", move |v: u8| match v {
            0 => Some(None),
            1 => Some(Some(false)),
            2 => Some(Some(true)),
            _ => None,
        })?,
        scope: load(r, "nets.scope", move |v: u32| {
            (v <= sl).then(|| ScopeId::new(v))
        })?,
    };
    let len = table_len(&[
        ("nets.name", nets.name.len()),
        ("nets.parent", nets.parent.len()),
        ("nets.alive", nets.alive.len()),
        ("nets.bit", nets.bit.len()),
        ("nets.constant", nets.constant.len()),
        ("nets.scope", nets.scope.len()),
    ])?;
    Ok((nets, len))
}

/// Reads the pins sections and returns the table with its row count.
fn load_pins(r: &Reader, size: Sizes) -> Result<(PinTable, u32), CheckpointError> {
    let Sizes {
        names: nn,
        insts: il,
        nets: nl,
        ..
    } = size;
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let pins = PinTable {
        inst: load(r, "pins.inst", move |v: u32| below(v, il).map(InstId::new))?,
        port: id("pins.port")?,
        net: load(r, "pins.net", move |v: u32| match v {
            u32::MAX => Some(None),
            v => below(v, nl).map(|n| Some(NetId::new(n))),
        })?,
        alive: alive("pins.alive")?,
        prev_in_inst: Column::new(),
        bit: load(r, "pins.bit", Some::<i32>)?,
    };
    let len = table_len(&[
        ("pins.inst", pins.inst.len()),
        ("pins.port", pins.port.len()),
        ("pins.net", pins.net.len()),
        ("pins.alive", pins.alive.len()),
        ("pins.bit", pins.bit.len()),
    ])?;
    Ok((pins, len))
}

/// A point stored as two `i32`.
#[allow(clippy::unnecessary_wraps, reason = "the shape `load` expects")]
fn point(v: [i32; 2]) -> Option<Point> {
    Some(Point { x: v[0], y: v[1] })
}

/// Reads a column of rectangles stored as two point sections: lower-left, then upper-right.
fn load_rects(r: &Reader, lo: &str, hi: &str) -> Result<Column<Rect>, CheckpointError> {
    let (los, his) = (load(r, lo, point)?, load(r, hi, point)?);
    if los.len() != his.len() {
        return Err(bad(hi, "has a different row count"));
    }
    let mut out = Column::new();
    for i in 0..los.len() {
        out.push(Rect {
            lo: *los.get(i),
            hi: *his.get(i),
        });
    }
    Ok(out)
}

/// The die area, track patterns and I/O pins of a checkpoint.
struct Floorplan {
    die: Option<Rect>,
    tracks: TrackTable,
    io_pins: IoPinTable,
}

/// Reads the die, track and I/O pin sections. The ports of the I/O pins are checked later,
/// by [`check_io_pin_refs`], because dead rows may hold any port.
fn load_floorplan(r: &Reader) -> Result<Floorplan, CheckpointError> {
    let alive = |section: &str| load(r, section, flag);
    let corners = load(r, "design.die", point)?;
    let die = match corners.len() {
        0 => None,
        2 => {
            let die = Rect {
                lo: *corners.get(0),
                hi: *corners.get(1),
            };
            if !is_normalised(&die) {
                return Err(bad("design.die", "is not a normalised rectangle"));
            }
            Some(die)
        }
        _ => return Err(bad("design.die", "does not have 0 or 2 rows")),
    };
    let layer = load(r, "tracks.layer", move |v: u32| Some(LayerId::new(v)))?;
    let tracks = TrackTable {
        mask: load_track_masks(r, layer.len())?,
        layer,
        dir: load(r, "tracks.dir", track_dir_from_code)?,
        start: load(r, "tracks.start", Some::<i32>)?,
        count: load(r, "tracks.count", Some::<u32>)?,
        step: load(r, "tracks.step", Some::<i32>)?,
        alive: alive("tracks.alive")?,
    };
    table_len(&[
        ("tracks.layer", tracks.layer.len()),
        ("tracks.dir", tracks.dir.len()),
        ("tracks.start", tracks.start.len()),
        ("tracks.count", tracks.count.len()),
        ("tracks.step", tracks.step.len()),
        ("tracks.alive", tracks.alive.len()),
    ])?;
    let io_pins = IoPinTable {
        port: load(r, "iopins.port", move |v: u32| Some(PortId::new(v)))?,
        layer: load(r, "iopins.layer", Some::<u32>)?,
        shape: load_rects(r, "iopins.shape_lo", "iopins.shape_hi")?,
        at: load(r, "iopins.at", point)?,
        orient: load(r, "iopins.orient", orient_from_code)?,
        status: load(r, "iopins.status", status_from_code)?,
        alive: alive("iopins.alive")?,
    };
    table_len(&[
        ("iopins.port", io_pins.port.len()),
        ("iopins.layer", io_pins.layer.len()),
        ("iopins.shape_lo", io_pins.shape.len()),
        ("iopins.at", io_pins.at.len()),
        ("iopins.orient", io_pins.orient.len()),
        ("iopins.status", io_pins.status.len()),
        ("iopins.alive", io_pins.alive.len()),
    ])?;
    check_unplaced_io_pins(&io_pins)?;
    Ok(Floorplan {
        die,
        tracks,
        io_pins,
    })
}

/// The blockages, regions, groups, datapath regions and route segments of a checkpoint.
struct Physical {
    blockages: BlockageTable,
    regions: RegionTable,
    region_rects: RegionRectTable,
    groups: GroupTable,
    dp_regions: DpRegionTable,
    segs: SegTable,
}

/// Reads the blockage, region, group and segment sections. References to other tables are
/// Reads the segments.
fn load_segs(r: &Reader) -> Result<SegTable, CheckpointError> {
    let alive = |section: &str| load(r, section, flag);
    let segs = SegTable {
        net: load(r, "segs.net", move |v: u32| Some(NetId::new(v)))?,
        layer: load(r, "segs.layer", move |v: u32| Some(LayerId::new(v)))?,
        a: load(r, "segs.a", point)?,
        b: load(r, "segs.b", point)?,
        width: load(r, "segs.width", Some::<i32>)?,
        alive: alive("segs.alive")?,
        ..SegTable::default()
    };
    table_len(&[
        ("segs.net", segs.net.len()),
        ("segs.layer", segs.layer.len()),
        ("segs.a", segs.a.len()),
        ("segs.b", segs.b.len()),
        ("segs.width", segs.width.len()),
        ("segs.alive", segs.alive.len()),
    ])?;
    let mut segs = segs;
    route::load_seg_columns(r, &mut segs)?;
    Ok(segs)
}

/// checked later, by [`check_physical_refs`], because dead rows may hold any reference.
fn load_physical(r: &Reader, names: u32) -> Result<Physical, CheckpointError> {
    let id = |section: &str| load(r, section, move |v: u32| below(v, names).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let blockages = BlockageTable {
        kind: load(r, "blockages.kind", blockage_kind_from_code)?,
        rect: load_rects(r, "blockages.rect_lo", "blockages.rect_hi")?,
        max_density: load(r, "blockages.max_density", move |v: u64| {
            Some(f64::from_bits(v))
        })?,
        layer: load(r, "blockages.layer", Some::<u32>)?,
        alive: alive("blockages.alive")?,
    };
    table_len(&[
        ("blockages.kind", blockages.kind.len()),
        ("blockages.rect_lo", blockages.rect.len()),
        ("blockages.max_density", blockages.max_density.len()),
        ("blockages.layer", blockages.layer.len()),
        ("blockages.alive", blockages.alive.len()),
    ])?;
    let regions = RegionTable {
        name: id("regions.name")?,
        kind: load(r, "regions.kind", region_kind_from_code)?,
        alive: alive("regions.alive")?,
    };
    table_len(&[
        ("regions.name", regions.name.len()),
        ("regions.kind", regions.kind.len()),
        ("regions.alive", regions.alive.len()),
    ])?;
    let region_rects = RegionRectTable {
        region: load(r, "region_rects.region", move |v: u32| {
            Some(RegionId::new(v))
        })?,
        rect: load_rects(r, "region_rects.rect_lo", "region_rects.rect_hi")?,
        alive: alive("region_rects.alive")?,
    };
    table_len(&[
        ("region_rects.region", region_rects.region.len()),
        ("region_rects.rect_lo", region_rects.rect.len()),
        ("region_rects.alive", region_rects.alive.len()),
    ])?;
    let groups = GroupTable {
        name: id("groups.name")?,
        region: load(r, "groups.region", Some::<u32>)?,
        alive: alive("groups.alive")?,
    };
    table_len(&[
        ("groups.name", groups.name.len()),
        ("groups.region", groups.region.len()),
        ("groups.alive", groups.alive.len()),
    ])?;
    let mut dp_regions = DpRegionTable {
        name: id("dp_regions.name")?,
        alive: alive("dp_regions.alive")?,
        ..DpRegionTable::default()
    };
    load_dp_arith(r, &mut dp_regions)?;
    table_len(&[
        ("dp_regions.name", dp_regions.name.len()),
        ("dp_regions.alive", dp_regions.alive.len()),
    ])?;
    let segs = load_segs(r)?;
    Ok(Physical {
        blockages,
        regions,
        region_rects,
        groups,
        dp_regions,
        segs,
    })
}

/// Live rows must follow the rules the `Txn` calls enforce, and must refer to live rows.
/// Dead rows are not checked.
fn check_physical_refs(d: &Design) -> Result<(), CheckpointError> {
    check_dp_refs(d)?;
    check_blockage_refs(d)
}

/// The record and ports of the datapath regions: none on a dead region, nets in range.
fn check_dp_refs(d: &Design) -> Result<(), CheckpointError> {
    let dp = &d.dp_regions;
    for i in 0..dp.len() {
        let live = *dp.alive.get(i);
        let has =
            dp.record.get(i).is_some() || dp.ports.get(i).is_some() || dp.addends.get(i).is_some();
        if !live && has {
            return Err(bad(
                "dp_regions.kind",
                "has a record or ports on a dead region",
            ));
        }
        let ports = dp.ports.get(i).as_deref().unwrap_or(&[]);
        if ports.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err(bad(
                "dp_ports.role_tag",
                "the roles of a region are not sorted",
            ));
        }
        for n in ports.iter().filter_map(|p| p.1.as_ref()) {
            if n.raw() >= d.nets.len() {
                return Err(bad("dp_ports.net", "is out of range"));
            }
            if !d.nets.is_alive(*n) {
                return Err(bad("dp_ports.net", "names a dead net"));
            }
        }
        if !ports.is_empty() && dp.record.get(i).is_none() {
            return Err(bad("dp_ports.net", "belongs to a region with no record"));
        }
        let addends = dp.addends.get(i).as_deref().unwrap_or(&[]);
        for p in ports {
            if !crate::dp_region::fuse_role_fits(p.0, addends) {
                return Err(bad(
                    "dp_ports.role_addend",
                    "names an addend or a bit the region does not have",
                ));
            }
        }
        if let Some(rec) = dp.record.get(i) {
            if rec.parent == Some(DpRegionId::new(i)) {
                return Err(bad("dp_regions.parent", "is the region itself"));
            }
            // A region with a record sits in a region with none (the operator), except the
            // final adder of a multiplier or add tree, which sits in its `Sum` region. A `Sum`
            // region is never inside a region with a record, so the chain is two deep at most.
            if let Some(p) = rec.parent
                && let Some(up) = dp.record.get(p.raw())
                && (rec.kind != crate::dp_region::ArithKind::Add
                    || up.kind != crate::dp_region::ArithKind::Sum)
            {
                return Err(bad(
                    "dp_regions.parent",
                    "is a region with a record that is no sum region of an adder",
                ));
            }
        }
    }
    Ok(())
}

fn check_blockage_refs(d: &Design) -> Result<(), CheckpointError> {
    let t = &d.blockages;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        if !is_normalised(t.rect.get(i)) {
            return Err(bad(
                "blockages.rect_lo/rect_hi",
                "is not a normalised rectangle",
            ));
        }
        let density = *t.max_density.get(i);
        let routing = *t.kind.get(i) == BlockageKind::Routing;
        if *t.kind.get(i) == BlockageKind::PlacementPartial {
            if !density.is_finite() {
                return Err(bad("blockages.max_density", "is not a finite number"));
            }
            if !(0.0..=100.0).contains(&density) {
                return Err(bad("blockages.max_density", "is outside 0 to 100"));
            }
            if density.is_sign_negative() {
                return Err(bad("blockages.max_density", "is a negative zero"));
            }
        } else if density.to_bits() != 0 {
            return Err(bad(
                "blockages.max_density",
                "is not 0 for a kind that has no density",
            ));
        }
        match (routing, *t.layer.get(i) != NO_LAYER) {
            (true, false) => {
                return Err(bad("blockages.layer", "is missing for a routing blockage"));
            }
            (false, true) => {
                return Err(bad("blockages.layer", "is set for a placement blockage"));
            }
            _ => {}
        }
    }
    let t = &d.groups;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        if let Some(region) = t.region_of(GroupId::new(i)) {
            check_region_ref(d, "groups.region", region)?;
        }
    }
    let t = &d.region_rects;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        if !is_normalised(t.rect.get(i)) {
            return Err(bad(
                "region_rects.rect_lo/rect_hi",
                "is not a normalised rectangle",
            ));
        }
        check_region_ref(d, "region_rects.region", *t.region.get(i))?;
    }
    check_inst_refs(d)?;
    d.segs.try_each_live(|_, s| {
        if s.net.raw() >= d.nets.len() {
            return Err(bad("segs.net", "is out of range"));
        }
        if !d.nets.is_alive(s.net) {
            return Err(bad("segs.net", "names a deleted net"));
        }
        if s.layer.raw() == NO_LAYER {
            return Err(bad("segs.layer", "is the reserved no-layer value"));
        }
        let path = s.form == crate::route_tables::SegForm::Path;
        if path && s.a.x != s.b.x && s.a.y != s.b.y {
            return Err(bad("segs.b", "is not horizontal or vertical"));
        }
        if path && s.width < 1 {
            return Err(bad("segs.width", "is below 1"));
        }
        Ok(())
    })?;
    route::check_route_refs(d)
}

/// The groups and datapath regions of the live instances exist and are live.
fn check_inst_refs(d: &Design) -> Result<(), CheckpointError> {
    let t = &d.insts;
    each_chunk(t.alive.chunk_count(), |k| {
        let (alive, group) = (t.alive.cold_chunk(k), t.group.cold_chunk(k));
        for j in (0..alive.len()).filter(|&j| alive[j]) {
            if let Some(group) = InstTable::group_from(group[j]) {
                if group.raw() >= d.groups.len() {
                    return Err(bad("insts.group", "is out of range"));
                }
                if !d.groups.is_alive(group) {
                    return Err(bad("insts.group", "names a deleted group"));
                }
            }
        }
        Ok(())
    })?;
    each_chunk(t.alive.chunk_count(), |k| {
        let (alive, region) = (t.alive.cold_chunk(k), t.dp_region.cold_chunk(k));
        for j in (0..alive.len()).filter(|&j| alive[j]) {
            if let Some(r) = region[j] {
                if r.raw() >= d.dp_regions.len() {
                    return Err(bad("insts.dp_region", "is out of range"));
                }
                if !d.dp_regions.is_alive(r) {
                    return Err(bad("insts.dp_region", "names a dead region"));
                }
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// Live rows must use cells and layers the library set has. Without a library set there
/// is no cell, and every layer is allowed. Dead rows are not checked.
fn check_lib_refs(d: &Design) -> Result<(), CheckpointError> {
    let cells = d.libs.as_ref().map_or(0, |l| l.cell_count());
    let t = &d.insts;
    each_chunk(t.alive.chunk_count(), |k| {
        let (alive, master) = (t.alive.cold_chunk(k), t.master.cold_chunk(k));
        for j in (0..alive.len()).filter(|&j| alive[j]) {
            if let MasterRef::LibCell(c) = master[j]
                && c.raw() >= cells
            {
                return Err(bad("insts.master", "names a cell outside the library set"));
            }
        }
        Ok(())
    })?;
    let Some(libs) = &d.libs else {
        return Ok(());
    };
    let layers = libs.layers().len();
    let outside = |raw: u32| usize::try_from(raw).map_or(true, |r| r >= layers);
    let t = &d.tracks;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        if outside(t.layer.get(i).raw()) {
            return Err(bad("tracks.layer", "names a layer outside the library set"));
        }
    }
    let t = &d.io_pins;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let layer = *t.layer.get(i);
        if layer != NO_LAYER && outside(layer) {
            return Err(bad("iopins.layer", "names a layer outside the library set"));
        }
    }
    let t = &d.blockages;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let layer = *t.layer.get(i);
        if layer != NO_LAYER && outside(layer) {
            return Err(bad(
                "blockages.layer",
                "names a layer outside the library set",
            ));
        }
    }
    let t = &d.segs;
    each_chunk(t.alive.chunk_count(), |k| {
        let (alive, layer) = (t.alive.cold_chunk(k), t.layer.cold_chunk(k));
        if (0..alive.len()).any(|j| alive[j] && outside(layer[j].raw())) {
            return Err(bad("segs.layer", "names a layer outside the library set"));
        }
        Ok(())
    })?;
    route::check_route_lib_refs(d, outside)
}

fn check_region_ref(d: &Design, section: &str, region: RegionId) -> Result<(), CheckpointError> {
    if region.raw() >= d.regions.len() {
        return Err(bad(section, "is out of range"));
    }
    if !d.regions.is_alive(region) {
        return Err(bad(section, "names a deleted region"));
    }
    Ok(())
}

/// A live I/O pin must sit on a live port of the top module. Dead rows are not checked for
/// that; a row of one site, live or not, must store no step.
fn check_io_pin_refs(d: &Design) -> Result<(), CheckpointError> {
    check_one_site_rows(&d.rows)?;
    let t = &d.io_pins;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let port = *t.port.get(i);
        if !is_normalised(t.shape.get(i)) {
            return Err(bad(
                "iopins.shape_lo/shape_hi",
                "is not a normalised rectangle",
            ));
        }
        if port.raw() >= d.ports.len() {
            return Err(bad("iopins.port", "is out of range"));
        }
        if !d.ports.is_alive(port) {
            return Err(bad("iopins.port", "names a deleted port"));
        }
        if Some(*d.ports.module.get(port.raw())) != d.top {
            return Err(bad("iopins.port", "names a port outside the top module"));
        }
    }
    Ok(())
}

/// Builds the design from a checkpoint, checking every value and every reference.
///
/// `generation` is 0. The derived pin-list columns are rebuilt.
#[allow(clippy::too_many_lines, reason = "one table after the other")]
pub(crate) fn to_design(r: &Reader, reg: &SectionRegistry) -> Result<Design, CheckpointError> {
    let present = check_sections(r, reg)?;
    let names = load_names(r)?;
    let nn = names.len();
    let id = |section: &str| load(r, section, move |v: u32| below(v, nn).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let hwm = r.manifest().hwm;

    let modules = ModuleTable {
        name: id("modules.name")?,
        alive: alive("modules.alive")?,
    };
    let ml = table_len(&[
        ("modules.name", modules.name.len()),
        ("modules.alive", modules.alive.len()),
    ])?;

    let scopes = load_scopes(r, nn, ml)?;
    let size = Sizes {
        names: nn,
        modules: ml,
        scopes: scopes.len(),
        insts: 0,
        nets: 0,
    };
    let (insts, il) = load_insts(r, size)?;
    let size = Sizes { insts: il, ..size };
    let (nets, nl) = load_nets(r, size)?;
    let size = Sizes { nets: nl, ..size };
    let (pins, pl) = load_pins(r, size)?;
    let logic = load_logic(r, size)?;

    let rows = RowTable {
        name: id("rows.name")?,
        site: id("rows.site")?,
        origin: load(r, "rows.origin", point)?,
        orient: load(r, "rows.orient", orient_from_code)?,
        count: load(r, "rows.count", Some::<u32>)?,
        step: load(r, "rows.step", point)?,
        alive: alive("rows.alive")?,
    };
    let rl = table_len(&[
        ("rows.name", rows.name.len()),
        ("rows.site", rows.site.len()),
        ("rows.origin", rows.origin.len()),
        ("rows.orient", rows.orient.len()),
        ("rows.count", rows.count.len()),
        ("rows.step", rows.step.len()),
        ("rows.alive", rows.alive.len()),
    ])?;
    let floorplan = load_floorplan(r)?;
    let physical = load_physical(r, nn)?;
    let rt = route::load_route(r, nn)?;

    check_high_water(&[
        ("hwm.modules", ml, hwm.modules),
        ("hwm.insts", il, hwm.insts),
        ("hwm.nets", nl, hwm.nets),
        ("hwm.pins", pl, hwm.pins),
        ("hwm.ports", logic.ports.len(), hwm.ports),
        ("hwm.buses", logic.buses.len(), hwm.buses),
        ("hwm.rows", rl, hwm.rows),
        ("hwm.tracks", floorplan.tracks.len(), hwm.tracks),
        ("hwm.iopins", floorplan.io_pins.len(), hwm.iopins),
        ("hwm.blockages", physical.blockages.len(), hwm.blockages),
        ("hwm.regions", physical.regions.len(), hwm.regions),
        (
            "hwm.region_rects",
            physical.region_rects.len(),
            hwm.region_rects,
        ),
        ("hwm.groups", physical.groups.len(), hwm.groups),
        ("hwm.segs", physical.segs.len(), hwm.segs),
        ("hwm.dp_regions", physical.dp_regions.len(), hwm.dp_regions),
        ("hwm.vias", rt.vias.len(), hwm.vias),
        ("hwm.via_defs", rt.via_defs.len(), hwm.via_defs),
        ("hwm.gcell_grid", rt.gcell_grid.len(), hwm.gcell_grid),
    ])?;
    let libs = load_libs(r, &names)?;
    let corners = load_corners(r, &names, libs.as_ref())?;
    let constraints = load_constraints(r)?;
    let scenarios = load_scenarios(r, &names, &corners, &constraints)?;
    let extensions = load_extensions(r, present, physical.dp_regions.len())?;
    let mut design = Design {
        generation: 0,
        names,
        modules,
        insts,
        nets,
        scopes,
        pins,
        rows,
        ports: logic.ports,
        buses: logic.buses,
        top: logic.top,
        die: floorplan.die,
        tracks: floorplan.tracks,
        io_pins: floorplan.io_pins,
        blockages: physical.blockages,
        regions: physical.regions,
        region_rects: physical.region_rects,
        groups: physical.groups,
        dp_regions: physical.dp_regions,
        segs: physical.segs,
        vias: rt.vias,
        via_defs: rt.via_defs,
        gcell_grid: rt.gcell_grid,
        libs,
        corners,
        constraints,
        scenarios,
        parasitics: Vec::new(),
        extensions,
    };
    check_scope_refs(&design)?;
    if let Some(rec) = design.ext::<crate::HierRecord>(&crate::HIER) {
        rec.validate_against(&design)
            .map_err(|e| bad("hier.record", &e))?;
    }
    check_logic_refs(&design)?;
    check_io_pin_refs(&design)?;
    check_physical_refs(&design)?;
    check_lib_refs(&design)?;
    design.rebuild_pin_links();
    design.parasitics = load_parasitics(r, &design)?;
    Ok(design)
}

/// Loads the values of the extensions that are present in the file.
fn load_extensions(
    r: &Reader,
    present: Vec<&'static ExtensionDef>,
    dp_regions: u32,
) -> Result<BTreeMap<&'static str, Arc<dyn Extension>>, CheckpointError> {
    let mut extensions = BTreeMap::new();
    for def in present {
        let value = (def.load)(&ExtReader::new(r, def, dp_regions))?;
        if value.def().name != def.name {
            return Err(bad(
                def.name,
                &format!("was loaded as extension {}", value.def().name),
            ));
        }
        extensions.insert(def.name, value);
    }
    Ok(extensions)
}

/// A live port or bus must belong to a live module, and a live port must connect to a live
/// net of its own module. The top module must be live. Range checks are done while loading.
fn check_logic_refs(d: &Design) -> Result<(), CheckpointError> {
    for i in (0..d.ports.len()).filter(|&i| *d.ports.alive.get(i)) {
        let module = *d.ports.module.get(i);
        if !d.modules.is_alive(module) {
            return Err(bad("ports.module", "names a deleted module"));
        }
        if let Some(net) = d.ports.net_of(PortId::new(i)) {
            if !d.nets.is_alive(net) {
                return Err(bad("ports.net", "names a deleted net"));
            }
            if *d.nets.parent.get(net.raw()) != module {
                return Err(bad("ports.net", "names a net of another module"));
            }
        }
    }
    for i in (0..d.buses.len()).filter(|&i| *d.buses.alive.get(i)) {
        if !d.modules.is_alive(*d.buses.module.get(i)) {
            return Err(bad("buses.module", "names a deleted module"));
        }
    }
    if let Some(top) = d.top
        && !d.modules.is_alive(top)
    {
        return Err(bad("design.top", "names a deleted module"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::design::Design;

    /// The pool check of [`check_pool`] over chunks of `size` offsets, and the bytes it let go.
    fn pool(offsets: &[u64], text: &[u8], size: usize) -> (Result<(), (bool, &'static str)>, u64) {
        let chunks: Vec<&[u64]> = offsets.chunks(size).collect();
        let mut released = 0;
        let r = check_pool(
            u32::try_from(chunks.len()).unwrap(),
            text,
            |i| Ok(chunks[i as usize]),
            |_, s| released += s.end - s.start,
        );
        (r, released)
    }

    /// The check of the whole pool at once, as it was made before the pages were let go.
    fn whole(offsets: &[u64], text: &[u8]) -> Result<(), (bool, &'static str)> {
        if offsets.first() != Some(&0) {
            return Err((true, "does not start at 0"));
        }
        if offsets.last() != Some(&(text.len() as u64)) {
            return Err((true, "does not end at the byte count"));
        }
        if offsets.windows(2).any(|w| w[1] < w[0]) {
            return Err((true, "decreases"));
        }
        let text = std::str::from_utf8(text).map_err(|_| (false, "is not UTF-8"))?;
        if offsets
            .iter()
            .any(|&o| !text.is_char_boundary(usize::try_from(o).unwrap_or(usize::MAX)))
        {
            return Err((false, "is not UTF-8"));
        }
        Ok(())
    }

    #[test]
    fn a_pool_checked_a_chunk_at_a_time_lets_every_byte_go_once() {
        let names = ["", "u0", "\u{e9}t\u{e9}", "a/b", "\u{1f600}", "z"];
        let mut text = Vec::new();
        let mut offsets = vec![0u64];
        for n in names {
            text.extend_from_slice(n.as_bytes());
            offsets.push(text.len() as u64);
        }
        for size in 1..=offsets.len() {
            assert_eq!(
                pool(&offsets, &text, size),
                (Ok(()), text.len() as u64),
                "{size}"
            );
        }
    }

    proptest::proptest! {
        /// Read a chunk at a time, a pool passes and fails exactly as it does read whole.
        #[test]
        fn a_pool_checked_a_chunk_at_a_time_is_judged_as_one_checked_whole(
            text in proptest::collection::vec(proptest::prop_oneof![
                proptest::strategy::Just(b'a'), proptest::strategy::Just(0xc3u8),
                proptest::strategy::Just(0xa9u8), proptest::strategy::Just(0xffu8),
            ], 0..12),
            cuts in proptest::collection::vec(0u64..14, 0..8),
            size in 1usize..5,
        ) {
            let mut offsets = vec![0];
            let mut cuts = cuts;
            cuts.sort_unstable();
            offsets.extend(cuts);
            offsets.push(text.len() as u64);
            proptest::prop_assert_eq!(pool(&offsets, &text, size).0, whole(&offsets, &text));
            let last = offsets.len() - 1;
            offsets.swap(0, last);
            proptest::prop_assert_eq!(pool(&offsets, &text, size).0, whole(&offsets, &text));
        }
    }
    use crate::tables::{MasterRef, PlaceStatus};
    use craft_core::geom::{Orient, Point};
    use craft_core::id::{ModuleId, NameId, NetId};
    use std::sync::Arc;

    #[test]
    fn region_kind_codes_are_pinned() {
        for (k, c) in [
            (RegionKind::Fence, 0),
            (RegionKind::Guide, 1),
            (RegionKind::Plain, 2),
            (RegionKind::Inclusive, 3),
        ] {
            assert_eq!(region_kind_code(k), c);
            assert_eq!(region_kind_from_code(c), Some(k));
        }
        assert_eq!(region_kind_from_code(4), None);
        for (o, c) in [
            (InstOrigin::Netlist, 0),
            (InstOrigin::Repair, 1),
            (InstOrigin::Hold, 2),
        ] {
            assert_eq!(inst_origin_code(o), c);
            assert_eq!(inst_origin_from_code(c), Some(o));
        }
        assert_eq!(inst_origin_from_code(3), None);
    }

    #[test]
    fn sections_table_is_sorted() {
        assert!(SECTIONS.windows(2).all(|w| w[0].name < w[1].name));
        let new = ["dp_regions.alive", "dp_regions.name", "insts.dp_region"];
        let before = SECTIONS.iter().filter(|s| !new.contains(&s.name)).count();
        assert_eq!(SECTIONS.len(), before + 3);
        assert!(new.iter().all(|n| SECTIONS.iter().any(|s| s.name == *n)));
    }

    #[test]
    fn design_sections_match_table() {
        let d = Design::new();
        let secs = design_sections(&d, &d.names).unwrap();
        let got: Vec<_> = secs.iter().map(|s| (s.name, s.kind)).collect();
        let want: Vec<_> = SECTIONS.iter().map(|s| (s.name, s.kind)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn element_codes_are_pinned() {
        let all = [
            Orient::N,
            Orient::S,
            Orient::E,
            Orient::W,
            Orient::FN,
            Orient::FS,
            Orient::FE,
            Orient::FW,
        ];
        for (i, o) in all.into_iter().enumerate() {
            assert_eq!(usize::from(orient_code(o)), i);
            assert_eq!(orient_from_code(u8::try_from(i).unwrap()), Some(o));
        }
        assert_eq!(orient_from_code(8), None);
        let all = [
            PlaceStatus::Unplaced,
            PlaceStatus::Placed,
            PlaceStatus::Fixed,
        ];
        for (i, s) in all.into_iter().enumerate() {
            assert_eq!(usize::from(status_code(s)), i);
            assert_eq!(status_from_code(u8::try_from(i).unwrap()), Some(s));
        }
        assert_eq!(status_from_code(3), None);
    }

    fn bytes(secs: &[RawSection<'_>], name: &str) -> Vec<Vec<u8>> {
        let s = secs.iter().find(|s| s.name == name).unwrap();
        let n = usize::try_from(s.rows.div_ceil(65_536)).unwrap();
        (0..n).map(|i| (s.chunk)(i)).collect()
    }

    #[test]
    fn element_encodings() {
        let mut d = Design::new();
        d.names.push(Arc::from("a"));
        d.names.push(Arc::from(""));
        d.names.push(Arc::from("\u{e9}x"));
        let top = d.modules.push(NameId::new(0));
        let i = d.insts.push(
            crate::ROOT_SCOPE,
            NameId::new(0),
            top,
            MasterRef::LibCell(craft_core::id::LibCellId::new(5)),
        );
        d.insts.push(
            crate::ROOT_SCOPE,
            NameId::new(0),
            top,
            MasterRef::Module(ModuleId::new(2)),
        );
        d.insts
            .place(i, Point { x: -1, y: 2 }, Orient::FW, PlaceStatus::Fixed);
        d.pins.push(i, NameId::new(1), None);
        d.pins.push(i, NameId::new(1), Some(NetId::new(3)));
        let secs = design_sections(&d, &d.names).unwrap();
        let le = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(bytes(&secs, "insts.master"), vec![le(&[0, 5, 1, 2])]);
        assert_eq!(
            bytes(&secs, "insts.x"),
            vec![[(-1i32).to_le_bytes(), 0i32.to_le_bytes()].concat()]
        );
        assert_eq!(bytes(&secs, "insts.orient"), vec![vec![7, 0]]);
        assert_eq!(bytes(&secs, "insts.status"), vec![vec![2, 0]]);
        assert_eq!(bytes(&secs, "insts.alive"), vec![vec![1, 1]]);
        assert_eq!(bytes(&secs, "pins.net"), vec![le(&[u32::MAX, 3])]);
        let offs: Vec<u8> = [0u64, 1, 1, 4]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        assert_eq!(bytes(&secs, "names.offsets"), vec![offs]);
        assert_eq!(bytes(&secs, "names.bytes"), vec![b"a\xc3\xa9x".to_vec()]);
    }

    #[test]
    fn names_chunk_across_boundaries() {
        let mut d = Design::new();
        // Four names of 40 000 bytes and an empty one: 160 000 bytes, three chunks.
        for s in ["a", "", "b", "c", "d"] {
            let len = if s.is_empty() { 0 } else { 40_000 };
            d.names.push(Arc::from(s.repeat(len).as_str()));
        }
        let secs = design_sections(&d, &d.names).unwrap();
        let joined: Vec<u8> = bytes(&secs, "names.bytes").concat();
        let want: Vec<u8> = d.names.iter().flat_map(|n| n.as_bytes().to_vec()).collect();
        assert_eq!(joined, want);
        let chunks = bytes(&secs, "names.bytes");
        let sizes: Vec<usize> = chunks.iter().map(Vec::len).collect();
        assert_eq!(sizes, vec![65_536, 65_536, 28_928]);
    }
}
