//! Diagnostic codes of the tile pyramid (`TIL`).

use sc_api::diag::{Code, CodeInfo};

/// An archive file cannot be opened or read.
pub const TIL0001: Code = Code::error("TIL0001");
/// An archive does not follow the format.
pub const TIL0002: Code = Code::error("TIL0002");
/// A tile does not decode.
pub const TIL0003: Code = Code::error("TIL0003");
/// The archive cannot be written.
pub const TIL0004: Code = Code::error("TIL0004");
/// The design has no die.
pub const TIL0101: Code = Code::note("TIL0101");
/// Unplaced instances have no geometry.
pub const TIL0102: Code = Code::note("TIL0102");
/// Instances of modules are not drawn.
pub const TIL0103: Code = Code::note("TIL0103");
/// Instances have no library master.
pub const TIL0104: Code = Code::note("TIL0104");
/// Pins have no shapes in their master.
pub const TIL0105: Code = Code::note("TIL0105");
/// Pins of unplaced instances have no geometry.
pub const TIL0106: Code = Code::note("TIL0106");
/// Rows name a site the library does not have.
pub const TIL0107: Code = Code::note("TIL0107");
/// I/O pins are unplaced.
pub const TIL0108: Code = Code::note("TIL0108");
/// I/O pins have an empty shape.
pub const TIL0109: Code = Code::note("TIL0109");
/// Shapes lie outside the 32-bit coordinate range.
pub const TIL0110: Code = Code::note("TIL0110");
/// Tiles at the finest level hold more features of a layer than the cap.
pub const TIL0111: Code = Code::warning("TIL0111");

/// The codes of the tile pyramid.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: TIL0001,
        summary: "archive cannot be read",
        explanation: "The `.sctiles` file cannot be opened or mapped. The message names the \
                      file and the operating system error. Check the path and the permissions. \
                      Severity: error.",
    },
    CodeInfo {
        code: TIL0002,
        summary: "archive is malformed",
        explanation: "The file is not a tile archive of this format version: the header, the \
                      directory or a blob range is wrong. Build the archive again. Severity: error.",
    },
    CodeInfo {
        code: TIL0003,
        summary: "tile does not decode",
        explanation: "A tile is truncated, is larger than the decoder limits, or does not follow \
                      the tile encoding. The message names the reason. Build the archive again. \
                      Severity: error.",
    },
    CodeInfo {
        code: TIL0004,
        summary: "archive cannot be written",
        explanation: "The output file cannot be created or written. The message names the file \
                      and the operating system error. Severity: error.",
    },
    CodeInfo {
        code: TIL0101,
        summary: "design has no die",
        explanation: "The design stores no die, so the world is the box of the features and the \
                      viewer fits to it. Severity: note.",
    },
    CodeInfo {
        code: TIL0102,
        summary: "unplaced instances have no geometry",
        explanation: "Instances that are not placed have no position and are left out of the \
                      pyramid. The message gives their number. Severity: note.",
    },
    CodeInfo {
        code: TIL0103,
        summary: "instances of modules are not drawn",
        explanation: "The design is not flat: instances of modules have no box and are left out. \
                      Flatten the design before a placed view. Severity: note.",
    },
    CodeInfo {
        code: TIL0104,
        summary: "instances have no library master",
        explanation: "The library set has no master for these instances, so their size is \
                      unknown and they are left out. Severity: note.",
    },
    CodeInfo {
        code: TIL0105,
        summary: "pins have no shapes",
        explanation: "The master of the instance has no pin of this name with a shape. The pins \
                      are left out. Severity: note.",
    },
    CodeInfo {
        code: TIL0106,
        summary: "pins of unplaced instances have no geometry",
        explanation: "The instance of the pin is not placed, so the pin has no shape in the \
                      design. The pins are left out. Severity: note.",
    },
    CodeInfo {
        code: TIL0107,
        summary: "rows name an unknown site",
        explanation: "The library has no site of the name a row gives, so the row has no height \
                      and is left out. Severity: note.",
    },
    CodeInfo {
        code: TIL0108,
        summary: "I/O pins are unplaced",
        explanation: "These I/O pins have no location and are left out. Severity: note.",
    },
    CodeInfo {
        code: TIL0109,
        summary: "I/O pins have an empty shape",
        explanation: "These I/O pins have a shape of zero width or height and are left out. \
                      Severity: note.",
    },
    CodeInfo {
        code: TIL0110,
        summary: "shapes outside the coordinate range",
        explanation: "The oriented shape of these objects does not fit 32-bit DBU coordinates \
                      and is left out. Severity: note.",
    },
    CodeInfo {
        code: TIL0111,
        summary: "tiles over the feature cap at the finest level",
        explanation: "A tile of the finest level holds more features of one layer than the cap. \
                      The features stay vectors, none is dropped, and the layer is a raster at \
                      every coarser level. The message gives the number of tiles and the largest \
                      count. Severity: warning.",
    },
];
