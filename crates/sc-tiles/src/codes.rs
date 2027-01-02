//! Diagnostic codes of the tile pyramid (`TIL`).

use craft_api::diag::{Code, CodeInfo};

/// An archive file cannot be opened or read.
pub const TIL0001: Code = Code::error("TIL0001");
/// An archive does not follow the format.
pub const TIL0002: Code = Code::error("TIL0002");
/// A tile does not decode.
pub const TIL0003: Code = Code::error("TIL0003");
/// The archive cannot be written.
pub const TIL0004: Code = Code::error("TIL0004");
/// The scratch file of a build of tiles on request cannot be written or read.
pub const TIL0005: Code = Code::error("TIL0005");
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

/// Virtual route segments have no metal.
pub const TIL0112: Code = Code::note("TIL0112");
/// Shapes lie on a layer the library does not list.
pub const TIL0113: Code = Code::note("TIL0113");
/// Vias have a definition without rectangles.
pub const TIL0114: Code = Code::note("TIL0114");
/// The finest level was deepened to keep tiles under the feature cap.
pub const TIL0115: Code = Code::note("TIL0115");
/// Vias refer to a definition that does not exist.
pub const TIL0116: Code = Code::note("TIL0116");
/// The technology table of an archive is shorter than its layer list.
pub const TIL0118: Code = Code::note("TIL0118");
/// A metal layer has no preferred direction.
pub const TIL0119: Code = Code::note("TIL0119");
/// A cut layer has no metal layer below it.
pub const TIL0120: Code = Code::note("TIL0120");
/// The finest level was not deepened further because the entries would pass the budget.
pub const TIL0117: Code = Code::note("TIL0117");
/// Vias have no cut layer in their definition.
pub const TIL0121: Code = Code::note("TIL0121");
/// Via enclosures lie on a layer that is not next to the cut layer.
pub const TIL0122: Code = Code::note("TIL0122");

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
        code: TIL0005,
        summary: "scratch file of a tile build cannot be written",
        explanation: "A build of tiles on request keeps the rectangles of its rasters in memory up \
                      to a budget and the rest in a scratch file of the run directory of the \
                      server. The file cannot be made, written or read again. The message names \
                      the folder and the operating system error. Free disk space or make the run \
                      directory writable. The tiles of that build are not made. Severity: error.",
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
    CodeInfo {
        code: TIL0112,
        summary: "virtual route segments are not drawn",
        explanation: "A virtual route segment joins two points with no metal, so it has no \
                      rectangle and is left out. The message gives their number. Severity: note.",
    },
    CodeInfo {
        code: TIL0113,
        summary: "shapes on a layer the library does not list",
        explanation: "These route segments, vias, pins, obstructions or I/O pins lie on a layer \
                      index that the technology layers of the library do not have, or the design \
                      has no library. The shapes are kept and the layer is named by its index \
                      (`L<index>`), with no kind or direction. Severity: note.",
    },
    CodeInfo {
        code: TIL0114,
        summary: "vias have no rectangles",
        explanation: "The via definition of these vias has no rectangles (a cut pattern or an odd \
                      cut array without exact rectangles), so they are left out. The message \
                      gives their number. Severity: note.",
    },
    CodeInfo {
        code: TIL0115,
        summary: "the finest level is deeper than the instances need",
        explanation: "A tile of the finest level held more rectangles of a layer than the cap, so \
                      the finest level was moved down to the level that the ratio of the largest \
                      tile to the cap asks for, and further while a level lowered the largest \
                      tile, until none held more (or the limit was reached, then TIL0111 says \
                      so). No rectangle is dropped and no layer is a raster at the finest level. \
                      The message gives the number of levels. Severity: note.",
    },
    CodeInfo {
        code: TIL0116,
        summary: "vias refer to a definition that does not exist",
        explanation: "These vias name a via definition (of the library or of the design) that \
                      does not exist, so they are left out. The message gives their number. \
                      Severity: note.",
    },
    CodeInfo {
        code: TIL0121,
        summary: "vias have no cut layer",
        explanation: "The definition of these vias has no rectangle on a cut layer of the \
                      library, so they have no group of tiles to be in and are not drawn. The \
                      message gives their number. Severity: note.",
    },
    CodeInfo {
        code: TIL0122,
        summary: "via enclosures are not on the layers next to the cut",
        explanation: "These via rectangles lie on a layer that is not the layer directly below or \
                      directly above the cut layer of their via. They are kept as an enclosure \
                      below or above, by the side of the cut they lie on. The message gives \
                      their number. Severity: note.",
    },
    CodeInfo {
        code: TIL0117,
        summary: "the finest level was not deepened further",
        explanation: "Tiles of the finest level held more rectangles of a layer than the cap, but \
                      the next level would need more entries than the budget (four per rectangle, \
                      at least a floor of 16,777,216), so the build stopped there; TIL0111 gives \
                      the tiles that stay over the cap. No rectangle is dropped. The message \
                      gives the entries the next level would need. Severity: note.",
    },
    CodeInfo {
        code: TIL0118,
        summary: "the technology table of the archive is incomplete",
        explanation: "The metadata of the archive lists fewer metal flags, cut flags or \
                      directions than technology layers. A layer without its flag is drawn as a \
                      device layer, not as a cut, and without a direction. The message gives the \
                      counts. Severity: note.",
    },
    CodeInfo {
        code: TIL0119,
        summary: "a metal layer has no preferred direction",
        explanation: "The library gives this metal layer no horizontal or vertical preferred \
                      direction (a diagonal or unset one), so a viewer draws it with dots, not \
                      with a hatch of a direction. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: TIL0120,
        summary: "a cut layer has no metal layer below it",
        explanation: "No metal layer comes before this cut layer in the library order, so a \
                      viewer cannot give it the hue of the metal below and uses its neutral \
                      colour. The message names the layer. Severity: note.",
    },
];
