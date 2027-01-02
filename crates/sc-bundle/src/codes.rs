//! The diagnostic codes of this crate (prefix `BND`).

use craft_api::diag::{Code, CodeInfo};

/// A part manifest is larger than its cap or is not JSON of its format.
pub const MANIFEST: Code = Code::error("BND0001");
/// A part has another format name or version than the reader expects.
pub const FORMAT: Code = Code::error("BND0002");
/// A required column is missing, or a column is given without its companions.
pub const COLUMN_MISSING: Code = Code::error("BND0003");
/// The manifest length of a column differs from the length the part counts give.
pub const COLUMN_LENGTH: Code = Code::error("BND0004");
/// A file does not have the blake3 hash its manifest names.
pub const COLUMN_HASH: Code = Code::error("BND0005");
/// A column has another dtype than its meaning needs.
pub const COLUMN_DTYPE: Code = Code::error("BND0006");
/// A file of a part cannot be read or written.
pub const IO: Code = Code::error("BND0007");
/// A column or file name is not a plain file name.
pub const NAME: Code = Code::error("BND0008");
/// A count does not fit the index type of its column or of this host.
pub const COUNT_RANGE: Code = Code::error("BND0009");
/// A column value refers outside its target.
pub const COLUMN_VALUE: Code = Code::error("BND0010");
/// A floorplan or result part names another netlist or floorplan than the one given.
pub const PART_MISMATCH: Code = Code::error("BND0011");
/// A manifest lists a column that is not a column of its format.
pub const COLUMN_UNKNOWN: Code = Code::error("BND0012");
/// The size of a file differs from the size its manifest gives.
pub const FILE_SIZE: Code = Code::error("BND0013");
/// A column writer received another number of values than it declared.
pub const WRITE_COUNT: Code = Code::error("BND0014");
/// A manifest field has a value outside its range.
pub const MANIFEST_VALUE: Code = Code::error("BND0015");
/// A result part has no extra file of the name asked for.
pub const NO_FILE: Code = Code::error("BND0016");
/// A file of a part is not a regular file.
pub const NOT_REGULAR: Code = Code::error("BND0017");
/// An extra file of a result would take the name of a file of the part itself.
pub const RESERVED_NAME: Code = Code::error("BND0018");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: MANIFEST,
        summary: "bundle manifest not valid",
        explanation: "The JSON manifest of a bundle part (`netlist.json`, `floorplan.json` or \
                      `result.json`) is larger than 256 MiB, is not JSON, or does not have the \
                      fields of its format: a field is missing, unknown or of the wrong type. \
                      The message names the file and the field. Severity: error.",
    },
    CodeInfo {
        code: FORMAT,
        summary: "bundle part of another format or version",
        explanation: "The `format` or `version` of a bundle part differs from the one the reader \
                      knows. Write the part with a matching tool. Severity: error.",
    },
    CodeInfo {
        code: COLUMN_MISSING,
        summary: "required bundle column missing",
        explanation: "A column that the format requires is not listed in the manifest or was not \
                      written, or a column is given without the columns that come with it (for \
                      example `node_name_start` without `node_name_bytes`). The message names \
                      the columns. Severity: error.",
    },
    CodeInfo {
        code: COLUMN_LENGTH,
        summary: "bundle column length differs from the part counts",
        explanation: "The length of a column in the manifest differs from the length that the \
                      counts of the part give for it (for example `pin_dx` against the pin \
                      count), is not a multiple of 4 for a column of boxes, or is 0 for `box`, \
                      whose box 0 is the die. Severity: error.",
    },
    CodeInfo {
        code: COLUMN_HASH,
        summary: "bundle file hash differs",
        explanation: "The blake3 hash of a column file, or of an extra file of a result, differs \
                      from the hash in its manifest. The file changed after the manifest was \
                      written. Severity: error.",
    },
    CodeInfo {
        code: COLUMN_DTYPE,
        summary: "bundle column of another dtype",
        explanation: "The dtype of a column in the manifest differs from the dtype its meaning \
                      has in the format. Severity: error.",
    },
    CodeInfo {
        code: IO,
        summary: "bundle file cannot be read or written",
        explanation: "A file of a bundle part cannot be opened, read, written or renamed. The \
                      message names the file and the system error. Severity: error.",
    },
    CodeInfo {
        code: NAME,
        summary: "bundle name not valid",
        explanation: "A column or file name of a bundle part is empty, uses characters outside \
                      `A-Z a-z 0-9 . _ -`, or is `.` or `..`. Severity: error.",
    },
    CodeInfo {
        code: COUNT_RANGE,
        summary: "bundle count out of range",
        explanation: "A count of a part (nodes, pins, boxes, clusters) does not fit the index \
                      type of the column that refers to it, for example more than 2^32 nodes \
                      for the u32 `pin_node`, or does not fit the address space of this host. \
                      Severity: error.",
    },
    CodeInfo {
        code: COLUMN_VALUE,
        summary: "bundle column value out of range",
        explanation: "A column value refers outside its target: a CSR start that does not start \
                      at 0, decreases or does not end at its count, a pin node, cluster, box \
                      set or block index past the end, a node kind above 2, an orientation code \
                      above 7, a fixed or anchor flag above 1, a pin index that does not \
                      increase, a negative node size, a box with x0 > x1 or y0 > y1, a net weight \
                      that is not a number of 0 or more, or a blockage cap outside 0 to 1. The \
                      message names the column and the first such entry. Severity: error.",
    },
    CodeInfo {
        code: PART_MISMATCH,
        summary: "bundle parts do not belong together",
        explanation: "A floorplan or result part names, by hash, another netlist or floorplan \
                      part than the one it is used with. Severity: error.",
    },
    CodeInfo {
        code: COLUMN_UNKNOWN,
        summary: "unknown bundle column",
        explanation: "A manifest lists a column that its format does not have. Every column of a \
                      part is in the column table of the format page; a reader refuses any \
                      other. Severity: error.",
    },
    CodeInfo {
        code: FILE_SIZE,
        summary: "bundle file size differs from its manifest",
        explanation: "The size of a column file is not its manifest length times the size of its \
                      dtype, the size of an extra file of a result is not its `bytes`, or the \
                      file grew while it was read. Nothing past the size the manifest gives is \
                      read. Severity: error.",
    },
    CodeInfo {
        code: WRITE_COUNT,
        summary: "bundle writer got another number of values",
        explanation: "A column writer was given more values than the length it was created \
                      with, or was finished with fewer. The column is not written. Severity: \
                      error.",
    },
    CodeInfo {
        code: MANIFEST_VALUE,
        summary: "bundle manifest value out of range",
        explanation: "A field of a manifest has a value outside its range: `dbu_per_um` is 0, \
                      `counts.clusters` differs from the length of `clusters`, the die has no \
                      area, `rows` has a height or site width of 0 or less, a block id is not \
                      its index, a parent names no block or the parents form a cycle, a block \
                      box has x0 > x1 or y0 > y1, a density cap is outside 0 to 1, a routing \
                      capacity is not a number of 0 or more, a hash is not 64 lower-case hex \
                      digits, or the `trace` of a result is not one of its files. The message \
                      names the field. Severity: error.",
    },
    CodeInfo {
        code: NO_FILE,
        summary: "no such extra file in the bundle result",
        explanation: "An extra file of a result part was asked for by a name that its `files` \
                      table does not have. Severity: error.",
    },
    CodeInfo {
        code: NOT_REGULAR,
        summary: "bundle file is not a regular file",
        explanation: "A manifest or column file of a bundle part is a folder, a named pipe, a \
                      device or a socket. It is refused before it is opened, so a reader never \
                      waits on a pipe. Severity: error.",
    },
    CodeInfo {
        code: RESERVED_NAME,
        summary: "bundle result file name taken by the part",
        explanation: "An extra file of a result part was given the name of a file the part \
                      writes itself: `result.json`, a column file (`pos_x.bin`, `pos_y.bin`) or \
                      a name ending in `.part`, the suffix of a file being written. Severity: \
                      error.",
    },
];
