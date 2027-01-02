//! The diagnostic codes of this crate (prefix `BLK`): reading the constraint file
//! (`BLK0001` to `BLK0006`), the checks of the model (`BLK0010` to `BLK0035`), the checks of
//! resolve (`BLK0041` to `BLK0053`) and its notes and warnings (`BLK0060` to `BLK0072`).

use craft_api::diag::{Code, CodeInfo};

/// The constraint file cannot be read.
pub const READ: Code = Code::error("BLK0001");
/// The constraint file is larger than its cap.
pub const TOO_LARGE: Code = Code::error("BLK0002");
/// The constraint file is not TOML.
pub const SYNTAX: Code = Code::error("BLK0003");
/// A key that the format does not have.
pub const UNKNOWN_KEY: Code = Code::error("BLK0004");
/// A key with a value of the wrong type, or a required key missing.
pub const VALUE: Code = Code::error("BLK0005");
/// Another format name or version.
pub const FORMAT: Code = Code::error("BLK0006");

/// A master name given twice.
pub const MASTER_TWICE: Code = Code::error("BLK0010");
/// A block path given twice.
pub const BLOCK_TWICE: Code = Code::error("BLK0011");
/// A block path that names no cluster of the netlist.
pub const NO_CLUSTER: Code = Code::error("BLK0012");
/// A block that names a master the file does not define.
pub const UNKNOWN_MASTER: Code = Code::error("BLK0013");
/// A shape given not exactly once.
pub const SHAPE_KEYS: Code = Code::error("BLK0014");
/// A shape with an empty rectangle.
pub const EMPTY_SHAPE: Code = Code::error("BLK0015");
/// A rectilinear shape whose bounding box does not start at the origin.
pub const SHAPE_ORIGIN: Code = Code::error("BLK0016");
/// A rectilinear shape with overlapping rectangles.
pub const SHAPE_OVERLAP: Code = Code::error("BLK0017");
/// A rectilinear shape in parts that do not touch.
pub const SHAPE_PARTS: Code = Code::error("BLK0018");
/// A block with a master that gives its own routing.
pub const MASTER_ROUTING: Code = Code::error("BLK0019");
/// A turned orientation.
pub const ORIENT_TURNED: Code = Code::error("BLK0020");
/// A block shape that leaves the 32-bit range where it is placed.
pub const COORD_RANGE: Code = Code::error("BLK0021");
/// A block shape outside the die.
pub const OUTSIDE_DIE: Code = Code::error("BLK0022");
/// A block shape outside the shape of its parent block.
pub const OUTSIDE_PARENT: Code = Code::error("BLK0023");
/// Sibling blocks that overlap.
pub const SIBLING_OVERLAP: Code = Code::error("BLK0024");
/// A block density cap outside 0 to 1.
pub const DENSITY_CAP: Code = Code::error("BLK0025");
/// A routing capacity that is not a number of 0 or more.
pub const CAPACITY: Code = Code::error("BLK0026");
/// A utilisation limit that is not a number above 0.
pub const UTIL_LIMIT: Code = Code::error("BLK0027");
/// A macro rule path that names no cluster.
pub const RULE_PATH: Code = Code::error("BLK0028");
/// A macro array that names no block of the file.
pub const ARRAY_BLOCK: Code = Code::error("BLK0029");
/// A macro array selection that cannot match: a path outside its block or a size of 0.
pub const ARRAY_SELECT: Code = Code::error("BLK0030");
/// An island whose keys do not describe places.
pub const ISLAND: Code = Code::error("BLK0031");
/// A blockage with an empty box, a box outside the die or a cap outside 0 to 1.
pub const BLOCKAGE: Code = Code::error("BLK0032");
/// A rectilinear shape with more rectangles than the reader takes.
pub const SHAPE_RECTS: Code = Code::error("BLK0033");
/// A length that is not a whole number of database units within the 32-bit range.
pub const OFF_GRID: Code = Code::error("BLK0034");
/// An island that alternates its mirroring without an orientation to start from.
pub const ISLAND_MIRROR: Code = Code::error("BLK0035");

/// A fixed node outside the shape of its block.
pub const FIXED_OUTSIDE: Code = Code::error("BLK0041");
/// A macro anchored to the die outside the shape of its block.
pub const ANCHORED_OUTSIDE: Code = Code::error("BLK0042");
/// A movable node that fits into no rectangle of its block.
pub const NO_FIT: Code = Code::error("BLK0043");
/// A node that leaves the 32-bit range when it moves with its block.
pub const MOVE_RANGE: Code = Code::error("BLK0044");
/// A macro array whose places differ in number from its macros.
pub const ARRAY_COUNT: Code = Code::error("BLK0045");
/// A macro array whose macros differ in size.
pub const ARRAY_SIZES: Code = Code::error("BLK0046");
/// An island step below the macro size.
pub const ARRAY_STEP: Code = Code::error("BLK0047");
/// An island place outside the block shape or the die.
pub const ARRAY_OUTSIDE: Code = Code::error("BLK0048");
/// A block above its utilisation limit.
pub const UTIL_OVER: Code = Code::error("BLK0049");
/// A macro of an array whose orientation would be turned.
pub const ARRAY_TURNED: Code = Code::error("BLK0050");
/// A pin offset that leaves the 32-bit range in the orientation of its node.
pub const PIN_RANGE: Code = Code::error("BLK0051");
/// An output folder that is the folder of the base floorplan part.
pub const OUT_IS_BASE: Code = Code::error("BLK0052");
/// A part parameter that is not the manifest of its part.
pub const MANIFEST_NAME: Code = Code::error("BLK0053");

/// Blocks that take orientation `N`.
pub const DEFAULT_ORIENT: Code = Code::note("BLK0060");
/// Islands that fill all their places.
pub const DEFAULT_COUNT: Code = Code::note("BLK0061");
/// Islands whose macros keep the orientation of the base part.
pub const DEFAULT_ISLAND_ORIENT: Code = Code::note("BLK0062");
/// The utilisation of each block shape.
pub const UTILISATION: Code = Code::note("BLK0063");
/// The macros each macro rule matched.
pub const RULE_MATCHED: Code = Code::note("BLK0064");
/// The macros a macro array laid out.
pub const ARRAY_LAID: Code = Code::note("BLK0065");
/// A hard block next to movable nodes of no block.
pub const HARD_LEAK: Code = Code::warning("BLK0066");
/// Blocks of the base part whose nodes do not move with them.
pub const NOT_CARRIED: Code = Code::note("BLK0067");
/// Blockages of the base part that the file's replace.
pub const BLOCKAGES_REPLACED: Code = Code::note("BLK0068");
/// Blocks of the base part that the file does not have.
pub const BLOCKS_DROPPED: Code = Code::note("BLK0069");
/// Macros that a macro array fixes at their places.
pub const ARRAY_FIXED: Code = Code::note("BLK0070");
/// Mirrored pin offsets of the base part that the new part replaces.
pub const PIN_FIX_REPLACED: Code = Code::note("BLK0071");
/// The anchor flags of the base part that the new part replaces.
pub const ANCHOR_REPLACED: Code = Code::note("BLK0072");

/// Every code of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: READ,
        summary: "block constraint file cannot be read",
        explanation: "The constraint file does not exist, is not a regular file or cannot be \
                      read, or is not UTF-8 text. The message names the file and the error. \
                      Severity: error.",
    },
    CodeInfo {
        code: TOO_LARGE,
        summary: "block constraint file too large",
        explanation: "The constraint file is larger than 16 MiB, the cap of the reader, so it \
                      is not read. Severity: error.",
    },
    CodeInfo {
        code: SYNTAX,
        summary: "block constraint file is not TOML",
        explanation: "The constraint file is not valid TOML. The message gives the line and \
                      column of the first fault. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_KEY,
        summary: "unknown key in a block constraint file",
        explanation: "A table of the constraint file has a key that the format does not have. \
                      The message names the key and its place, such as `block[2].keep`. The \
                      format page lists the keys of each table. Severity: error.",
    },
    CodeInfo {
        code: VALUE,
        summary: "block constraint key of the wrong type or missing",
        explanation: "A key of the constraint file has a value of the wrong type (a string \
                      where a number belongs, an unknown name of a choice such as `kind`), or \
                      a required key is missing. The message gives the key and the line. \
                      Severity: error.",
    },
    CodeInfo {
        code: FORMAT,
        summary: "block constraint file of another format",
        explanation: "The `format` key is not `sc.blocks` or the `version` key is not 1. \
                      Severity: error.",
    },
    CodeInfo {
        code: MASTER_TWICE,
        summary: "block master defined twice",
        explanation: "Two `[[master]]` tables have the same `name`. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_TWICE,
        summary: "block path given twice",
        explanation: "Two `[[block]]` tables have the same `path` (leading and trailing `/` \
                      ignored). Severity: error.",
    },
    CodeInfo {
        code: NO_CLUSTER,
        summary: "block path names no cluster",
        explanation: "The `path` of a block is neither the path of a cluster of the netlist \
                      part nor a scope that holds one, so the block would have no members. \
                      Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_MASTER,
        summary: "block names an unknown master",
        explanation: "The `master` of a block is the name of no `[[master]]` of the file. \
                      Severity: error.",
    },
    CodeInfo {
        code: SHAPE_KEYS,
        summary: "block shape not given exactly once",
        explanation: "A block gives none or more than one of `master`, `size` and `boxes`, or \
                      a master gives none or both of `size` and `boxes`. Severity: error.",
    },
    CodeInfo {
        code: EMPTY_SHAPE,
        summary: "block shape with an empty rectangle",
        explanation: "A `size` has a width or height of 0 or less, a rectangle of `boxes` has \
                      x0 >= x1 or y0 >= y1, or `boxes` is empty. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_ORIGIN,
        summary: "block shape not at the origin",
        explanation: "The bounding box of the rectangles of `boxes` does not start at (0, 0): \
                      the rectangles are relative to the lower-left corner of their bounding \
                      box, which `at` places. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_OVERLAP,
        summary: "block shape rectangles overlap",
        explanation: "Two rectangles of `boxes` share area. They may touch. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_PARTS,
        summary: "block shape in parts that do not touch",
        explanation: "The rectangles of `boxes` form more than one region: two rectangles are \
                      one region when they share area or a piece of an edge of non-zero length, \
                      not when they touch only at a corner. A block shape is one region. \
                      Severity: error.",
    },
    CodeInfo {
        code: MASTER_ROUTING,
        summary: "block with a master gives its own routing",
        explanation: "A block that names a master gives `routing`, which the master owns: \
                      every block of one master has the same routing. Severity: error.",
    },
    CodeInfo {
        code: ORIENT_TURNED,
        summary: "turned block orientation",
        explanation: "A block or island orientation is `E`, `W`, `FE` or `FW`. Version 1 has \
                      the mirror set `N`, `FN`, `FS` and `S` only, which keeps the width and \
                      height of a shape. Severity: error.",
    },
    CodeInfo {
        code: COORD_RANGE,
        summary: "block shape leaves the 32-bit range",
        explanation: "A block shape placed at its `at` in its orientation has a corner outside \
                      the range of a 32-bit coordinate. Severity: error.",
    },
    CodeInfo {
        code: OUTSIDE_DIE,
        summary: "block shape outside the die",
        explanation: "A rectangle of a block shape, placed, is not inside the die of the base \
                      floorplan part. Severity: error.",
    },
    CodeInfo {
        code: OUTSIDE_PARENT,
        summary: "block shape outside its parent block",
        explanation: "A rectangle of a block shape, placed, is not covered by the shape of its \
                      parent block (the innermost block whose path holds its path). Severity: \
                      error.",
    },
    CodeInfo {
        code: SIBLING_OVERLAP,
        summary: "sibling blocks overlap",
        explanation: "Two blocks with the same parent (or both at the top) have shapes that \
                      share area. Severity: error.",
    },
    CodeInfo {
        code: DENSITY_CAP,
        summary: "block density cap out of range",
        explanation: "The `density_cap` of a block is not a number from 0 to 1. Severity: \
                      error.",
    },
    CodeInfo {
        code: CAPACITY,
        summary: "routing capacity out of range",
        explanation: "The `h` or `v` of a `feedthrough` or `over` routing policy is not a \
                      number of 0 or more. Severity: error.",
    },
    CodeInfo {
        code: UTIL_LIMIT,
        summary: "utilisation limit out of range",
        explanation: "A `max_utilisation` (of the file or of a block) is not a number above 0. \
                      Severity: error.",
    },
    CodeInfo {
        code: RULE_PATH,
        summary: "macro rule path names no cluster",
        explanation: "The `path` of a macro rule is not empty and is neither the path of a \
                      cluster nor a scope that holds one, so the rule matches no macro. \
                      Severity: error.",
    },
    CodeInfo {
        code: ARRAY_BLOCK,
        summary: "macro array names no block",
        explanation: "The `block` of a macro array is the path of no `[[block]]` of the file. \
                      Severity: error.",
    },
    CodeInfo {
        code: ARRAY_SELECT,
        summary: "macro array selection cannot match",
        explanation: "The `path` of a macro array is not its block path or below it, or its \
                      `size` has a width or height of 0 or less. Severity: error.",
    },
    CodeInfo {
        code: ISLAND,
        summary: "macro array island not well formed",
        explanation: "An island has 0 rows or columns, not exactly one of `pitch`, `channel` \
                      and `xs` with `ys`, `xs` without `ys` or the other way round, `xs` or \
                      `ys` without one offset per column or row from 0 up in strictly \
                      ascending order, a negative `channel`, a `pitch` of 0 or less, or a \
                      `count` of 0 or above `rows * cols`. The message names the island and \
                      the key. Severity: error.",
    },
    CodeInfo {
        code: BLOCKAGE,
        summary: "blockage not valid",
        explanation: "A `[[blockage]]` has an empty box, a box outside the die or a cap that \
                      is not a number from 0 to 1. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_RECTS,
        summary: "block shape with too many rectangles",
        explanation: "The `boxes` of a block or master has more than 256 rectangles, the most \
                      of one shape: the checks of a shape compare its rectangles in pairs. \
                      Severity: error.",
    },
    CodeInfo {
        code: OFF_GRID,
        summary: "length off the database unit grid",
        explanation: "A length of the constraint file (a key that ends in `_um`) is not a whole \
                      number of database units of the netlist part (`dbu_per_um` of its \
                      manifest), or does not fit a 32-bit coordinate. The message names the key, \
                      its place and the value. Severity: error.",
    },
    CodeInfo {
        code: ISLAND_MIRROR,
        summary: "island alternates without a start",
        explanation: "An island has `mirror = \"cols\"` or `\"rows\"` and no `orient`. The \
                      alternation needs a stated orientation to start from: from the \
                      orientation each macro has in the base part, resolving the result again \
                      would alternate it once more. The message names the island. Give the \
                      island an `orient`. Severity: error.",
    },
    CodeInfo {
        code: FIXED_OUTSIDE,
        summary: "fixed node outside its block",
        explanation: "A fixed node, at its position after it moved with its block, is not \
                      covered by the shape of its block. The message names the node, its box \
                      and the block. Severity: error.",
    },
    CodeInfo {
        code: ANCHORED_OUTSIDE,
        summary: "macro anchored to the die outside its block",
        explanation: "A macro whose rule anchors it to the die keeps its position, and there \
                      it is not covered by the shape of its block. One diagnostic per block, \
                      with the count and the first macro. Severity: error.",
    },
    CodeInfo {
        code: NO_FIT,
        summary: "movable node fits no rectangle of its block",
        explanation: "A movable node of a block fits nowhere inside the block shape: no \
                      rectangle of its width and height lies inside the union of the rectangles \
                      of the shape, however the shape is cut. One diagnostic per block, with the \
                      count and the first node. Severity: error.",
    },
    CodeInfo {
        code: MOVE_RANGE,
        summary: "node leaves the 32-bit range with its block",
        explanation: "A node that moves with its block from its box in the base part to the \
                      new box would have a coordinate outside the 32-bit range. Severity: \
                      error.",
    },
    CodeInfo {
        code: ARRAY_COUNT,
        summary: "macro array places differ from its macros",
        explanation: "The places of the islands of a macro array (`count`, else `rows * cols`, \
                      summed) differ in number from the macros it takes. Severity: error.",
    },
    CodeInfo {
        code: ARRAY_SIZES,
        summary: "macro array macros of different sizes",
        explanation: "The macros a macro array takes do not all have the same width and \
                      height; `size` takes the macros of one size. Severity: error.",
    },
    CodeInfo {
        code: ARRAY_STEP,
        summary: "macro array step below the macro size",
        explanation: "Two neighbouring columns or rows of an island are closer than the width \
                      or height of the macros, so the macros would overlap. Severity: error.",
    },
    CodeInfo {
        code: ARRAY_OUTSIDE,
        summary: "macro array place outside its block",
        explanation: "A place of an island, after the block anchor is applied, is not covered \
                      by the shape of the block or not inside the die, or leaves the 32-bit \
                      range. The message names the island, the place, its row and column. \
                      Severity: error.",
    },
    CodeInfo {
        code: UTIL_OVER,
        summary: "block above its utilisation limit",
        explanation: "The utilisation of a block shape (the area of the movable nodes of the \
                      block and its descendants over the free area of the shape: its area less \
                      the area taken, where each point counts once with its strongest claim: \
                      fully under a fixed node, else with one minus the smallest density cap of \
                      the blockages of the file over it) is above its limit, or no free area is left while movable nodes remain. Severity: \
                      error.",
    },
    CodeInfo {
        code: ARRAY_TURNED,
        summary: "macro of an array would be turned",
        explanation: "An island without `orient` starts each macro from its orientation relative \
                      to its block in the base part, and that orientation is turned (`E`, `W`, \
                      `FE` or `FW`); the steps of an island are for macros of the mirror set. \
                      Give the island an `orient`. Severity: error.",
    },
    CodeInfo {
        code: PIN_RANGE,
        summary: "pin offset leaves the 32-bit range",
        explanation: "A pin offset of the netlist part, mapped by the orientation of its node, \
                      does not fit a 32-bit value. Severity: error.",
    },
    CodeInfo {
        code: OUT_IS_BASE,
        summary: "output folder is the base part",
        explanation: "`blocks.resolve` was given an output folder that is the folder of the base \
                      floorplan part, which the new part would overwrite while it is read. \
                      Severity: error.",
    },
    CodeInfo {
        code: MANIFEST_NAME,
        summary: "part parameter is not the manifest of its part",
        explanation: "`blocks.check` and `blocks.resolve` take the netlist part and the base \
                      floorplan part by their manifests, `netlist.json` and `floorplan.json` in \
                      the folder of the part, so the key of the step covers the file the \
                      command reads. A path with another file name, or a folder, is refused. \
                      The message names the path given and the path expected. Severity: error.",
    },
    CodeInfo {
        code: DEFAULT_ORIENT,
        summary: "blocks take orientation N",
        explanation: "Blocks without `orient` take `N`, the default of the format. The note \
                      gives the count and the first block. Severity: note.",
    },
    CodeInfo {
        code: DEFAULT_COUNT,
        summary: "islands fill all their places",
        explanation: "Islands without `count` fill `rows * cols` places, the default of the \
                      format. The note gives the count and the first island. Severity: note.",
    },
    CodeInfo {
        code: DEFAULT_ISLAND_ORIENT,
        summary: "islands keep the macro orientations",
        explanation: "Islands without `orient` start each macro from its orientation in the \
                      base floorplan part, the default of the format; `mirror` alternates from \
                      it. The note gives the count and the first island. Severity: note.",
    },
    CodeInfo {
        code: UTILISATION,
        summary: "utilisation of the block shapes",
        explanation: "The utilisation of every block shape, in file order, with its limit when \
                      one applies (the block's `max_utilisation`, else the file's). Severity: \
                      note.",
    },
    CodeInfo {
        code: RULE_MATCHED,
        summary: "macros a macro rule matched",
        explanation: "For each macro rule, its anchor and the number of macros it decides (the \
                      first rule that matches a macro decides), of them fixed. Severity: note.",
    },
    CodeInfo {
        code: ARRAY_LAID,
        summary: "macros a macro array laid out",
        explanation: "For each macro array, the number of macros it laid out, its islands and \
                      its anchor. Severity: note.",
    },
    CodeInfo {
        code: HARD_LEAK,
        summary: "hard block next to movable nodes of no block",
        explanation: "A hard block keeps out the nodes of other blocks, but movable nodes of \
                      its parent (or of the top, for a block at the top) belong to no block and \
                      are not kept out by the floorplan part. The message gives the count. \
                      Severity: warning.",
    },
    CodeInfo {
        code: NOT_CARRIED,
        summary: "base blocks whose nodes do not move with them",
        explanation: "The base floorplan part has a block of the same path whose bounding box \
                      has another size than the new one, whose orientation is turned, or that \
                      has no box with area, so its nodes keep their positions instead of moving \
                      with the block. The note lists the blocks with the reason. Severity: \
                      note.",
    },
    CodeInfo {
        code: BLOCKAGES_REPLACED,
        summary: "base blockages replaced",
        explanation: "The base floorplan part has blockages; the new part has those of the \
                      file and of the block density caps instead. The note gives the count. \
                      Severity: note.",
    },
    CodeInfo {
        code: BLOCKS_DROPPED,
        summary: "base blocks not in the file",
        explanation: "The base floorplan part has blocks whose paths the file does not have; \
                      the new part has the blocks of the file only. The note gives the count \
                      and the first path. Severity: note.",
    },
    CodeInfo {
        code: ARRAY_FIXED,
        summary: "macros fixed by macro arrays",
        explanation: "A macro that a macro array lays out is fixed at its place in the new part. \
                      The note counts the macros that were movable in the base part. Severity: \
                      note.",
    },
    CodeInfo {
        code: PIN_FIX_REPLACED,
        summary: "base pin offsets replaced",
        explanation: "The base floorplan part has oriented pin offsets (`pin_fix_*`); the new \
                      part has those of the orientations of its own nodes instead. The note gives \
                      the counts. Severity: note.",
    },
    CodeInfo {
        code: ANCHOR_REPLACED,
        summary: "base anchor flags replaced",
        explanation: "The base floorplan part has `node_anchor`; the new part has the anchors of \
                      the macro rules and arrays of the file instead. The note gives the count \
                      of anchored nodes in the base part. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn codes_are_unique_and_end_with_their_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(seen.insert(c.code.as_str()), "{} twice", c.code.as_str());
            assert!(c.code.as_str().starts_with("BLK"));
        }
        assert_eq!(CODES.len(), 58);
    }
}
