//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A floorplan parameter is out of range.
pub const BAD_PARAM: Code = Code::error("FLP0001");
/// The site cannot be chosen.
pub const SITE: Code = Code::error("FLP0002");
/// The I/O layer is not a routing layer of the library.
pub const IO_LAYER: Code = Code::error("FLP0003");
/// The design already has a die, rows or I/O pins.
pub const EXISTING: Code = Code::error("FLP0004");
/// The design has an instance of a master that is not a row-based standard cell.
pub const MACRO: Code = Code::error("FLP0005");
/// The top module has an instance of a module.
pub const HIERARCHICAL: Code = Code::error("FLP0006");
/// The top module has no cell instance.
pub const NO_AREA: Code = Code::error("FLP0007");
/// The die does not fit the database coordinate range.
pub const TOO_LARGE: Code = Code::error("FLP0008");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("FLP0009");
/// The design has no top module.
pub const NO_TOP: Code = Code::error("FLP0010");
/// Two I/O pins land on the same point.
pub const PIN_COLLISION: Code = Code::error("FLP0011");
/// The core has more rows than the cap.
pub const TOO_MANY_ROWS: Code = Code::error("FLP0012");
/// The site has no positive size.
pub const SITE_SIZE: Code = Code::error("FLP0013");
/// The core margin does not fit the database coordinate range.
pub const MARGIN_RANGE: Code = Code::error("FLP0014");
/// Some I/O pins sit on an edge that holds no track of the I/O layer.
pub const NO_TRACK: Code = Code::note("FLP0015");

/// A block does not fit the core, or the fixed blocks do not fit together.
pub const MACRO_FIT: Code = Code::error("FLP0016");
/// The design has instances of abstract estimated block views (note).
pub const ESTIMATED_MACROS: Code = Code::note("FLP0017");
/// The top module has an instance of a module whose definition is kept.
pub const KEPT: Code = Code::error("FLP0018");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BAD_PARAM,
        summary: "a floorplan parameter is out of range",
        explanation: "Utilisation must be a number above 0 and at most 1, the aspect ratio (height over width) a number above 0, and the core margin a number of microns that is 0 or more. The message names the parameter. No parameter has a default. Severity: error.",
    },
    CodeInfo {
        code: SITE,
        summary: "the placement site cannot be chosen",
        explanation: "Rows need one site of class CORE. Without a `site` parameter the library set must have exactly one such site; with one, the name must be one of them. The message lists the candidates. Name the site in the `site` parameter. Severity: error.",
    },
    CodeInfo {
        code: IO_LAYER,
        summary: "the I/O layer is not a routing layer of the library",
        explanation: "The `io_layer` parameter must name a routing layer of the loaded library set. The message lists the routing layers. Severity: error.",
    },
    CodeInfo {
        code: EXISTING,
        summary: "the design already has a floorplan",
        explanation: "The design has a die area, placement rows or I/O pins. The command does not overwrite them. Remove them first or skip the step. Severity: error.",
    },
    CodeInfo {
        code: MACRO,
        summary: "the design has an instance of a master that is not a row-based standard cell and not accepted",
        explanation: "An instance of a pad, cover or ring master needs a floorplan with pad placement, which this command does not make, and an instance of a block master needs the `macros` parameter (`movable` or `fixed`). Their area is not left out silently. Remove such instances from the netlist before this step, set `macros` for blocks, or floorplan the design in a flow that places them. Severity: error.",
    },
    CodeInfo {
        code: HIERARCHICAL,
        summary: "the top module has an instance of a module",
        explanation: "The area of an instance of a module of the design is not known to this command. Flatten the design first. Severity: error.",
    },
    CodeInfo {
        code: NO_AREA,
        summary: "the top module has no cell instance",
        explanation: "The core area is the cell area over the utilisation, so a design without cells has no core. Severity: error.",
    },
    CodeInfo {
        code: TOO_LARGE,
        summary: "the die does not fit the coordinate range",
        explanation: "The die computed from the area, utilisation, aspect ratio and margin has a coordinate above the largest database unit value. Raise the utilisation or lower the margin. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "the design has no library set",
        explanation: "Rows and cell areas come from the library set. Load a library first. Severity: error.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "the design has no top module",
        explanation: "The I/O pins belong to the ports of the top module. Load a netlist first. Severity: error.",
    },
    CodeInfo {
        code: PIN_COLLISION,
        summary: "two I/O pins land on the same point",
        explanation: "Two ports have the same pin location, after snapping to the track pitch of the I/O layer when it has one. The core boundary has too little room for the number of ports at this spacing. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_ROWS,
        summary: "the core has more rows than the cap",
        explanation: "The aspect ratio and the utilisation give a core with more rows than `MAX_ROWS` (the message names both numbers). A plan with that many rows costs memory in proportion, and no die of a real design comes near the cap. Check the aspect ratio: it is height over width. Severity: error.",
    },
    CodeInfo {
        code: SITE_SIZE,
        summary: "the site has no positive size",
        explanation: "A row needs a site whose width and height are above 0 DBU. The library set holds a site with another size. Severity: error.",
    },
    CodeInfo {
        code: MARGIN_RANGE,
        summary: "the core margin does not fit the coordinate range",
        explanation: "The core margin in microns, converted to database units, is above the largest coordinate. Lower `core_margin_um`. Severity: error.",
    },
    CodeInfo {
        code: NO_TRACK,
        summary: "some I/O pins sit on an edge that holds no track",
        explanation: "The core edge is shorter than the track pitch of the I/O layer, or holds no track, so the pins on it keep the unsnapped location. The message gives the number of pins. Severity: note.",
    },
    CodeInfo {
        code: MACRO_FIT,
        summary: "a block does not fit the core",
        explanation: "With `macros` set, a block instance is wider or taller than the core, or, with `fixed`, the blocks packed along the bottom edge of the core do not fit in it together. The message names the block, its master and the sizes. Lower the utilisation, change the aspect ratio or use `movable`. Severity: error.",
    },
    CodeInfo {
        code: ESTIMATED_MACROS,
        summary: "the design has instances of abstract estimated block views",
        explanation: "Some block instances have a master with the `sc_abstract` property: a generated view whose area and timing come from a fitted model, not from a layout. The core area counts their model area. The message gives the count and the masters. Severity: note.",
    },
    CodeInfo {
        code: KEPT,
        summary: "the top module has an instance of a kept definition",
        explanation: "An instance in the top module is of a module whose definition is marked as kept (a block, partition or multiply instantiated block). Flatten leaves such an instance as one unit, and a floorplan needs a block master with a size for it, which a module does not have. The message names the instance and the marker. Clear the marker with `design.keep` and flatten again, or give the module a library block master. Severity: error.",
    },
];
