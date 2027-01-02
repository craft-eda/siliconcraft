//! The diagnostic codes of the extractor (`EXT`).

use craft_api::diag::{Code, CodeInfo};

/// No library set is loaded.
pub const EXT0001: Code = Code::error("EXT0001");
/// The library has other than 1000 database units per micron.
pub const EXT0002: Code = Code::error("EXT0002");
/// The reach of a wire model is not a length.
pub const EXT0003: Code = Code::error("EXT0003");
/// A layer of the design is not in the model file.
pub const EXT0004: Code = Code::error("EXT0004");
/// A layer of a wire has no metal number.
pub const EXT0101: Code = Code::warning("EXT0101");
/// No pattern table row for the neighbourhood of a wire piece.
pub const EXT0102: Code = Code::warning("EXT0102");
/// A simpler table stood in for the table of a neighbourhood.
pub const EXT0103: Code = Code::note("EXT0103");
/// A routing layer has no resistance in the library.
pub const EXT0104: Code = Code::warning("EXT0104");
/// A via has no resistance in the library.
pub const EXT0105: Code = Code::warning("EXT0105");
/// A route segment that cannot be used was left out.
pub const EXT0106: Code = Code::warning("EXT0106");
/// A pin or I/O pin has no point and was left out of the network.
pub const EXT0107: Code = Code::note("EXT0107");
/// A pin touches no wire or via pad of its net on its layers.
pub const EXT0109: Code = Code::warning("EXT0109");
/// The shapes of a net form more than one piece.
pub const EXT0110: Code = Code::warning("EXT0110");
/// A wire is narrower than the narrowest table.
pub const EXT0111: Code = Code::note("EXT0111");
/// A power or ground net is not extracted.
pub const EXT0112: Code = Code::note("EXT0112");
/// A wire model has no capacitance for a piece of wire.
pub const EXT0118: Code = Code::warning("EXT0118");
/// A wire model has no resistance for a piece of wire.
pub const EXT0119: Code = Code::warning("EXT0119");
/// A wire model has no resistance for a via.
pub const EXT0120: Code = Code::warning("EXT0120");
/// The part of the wire of a layer that a wire model does not cover.
pub const EXT0121: Code = Code::warning("EXT0121");
/// The next metal of the design is not the next layer of the model file.
pub const EXT0122: Code = Code::warning("EXT0122");
/// Nets that the ends of a wire took below 0.
pub const EXT0123: Code = Code::note("EXT0123");
/// A wire model has no number for what the ends of the wires of a layer add.
pub const EXT0124: Code = Code::warning("EXT0124");
/// Neighbours past their ends that are taken at the least gap of the layer.
pub const EXT0125: Code = Code::note("EXT0125");
/// Wires with a shape of a cell beside them that is closer than the smallest spacing.
pub const EXT0126: Code = Code::note("EXT0126");
/// Wires with a shape of a cell around them that has no mask on a layer with several.
pub const EXT0127: Code = Code::note("EXT0127");
/// Obstructions of cells that are for the router only and count as no metal.
pub const EXT0128: Code = Code::note("EXT0128");
/// Two metals in a row with the same direction.
pub const EXT0129: Code = Code::note("EXT0129");
/// Metal two layers away that is taken as a solid plate because the model does not know it.
pub const EXT0130: Code = Code::note("EXT0130");
/// A wire model has no capacitance for the cuts of a via.
pub const EXT0131: Code = Code::warning("EXT0131");
/// The couplings of the nodes were not kept.
pub const EXT0132: Code = Code::error("EXT0132");
/// A wire model does not know metal ahead of the end of a wire.
pub const EXT0133: Code = Code::warning("EXT0133");
/// A wire model has the cuts of a via for a pin of another length only.
pub const EXT0134: Code = Code::warning("EXT0134");
/// The metal next to wires has sizes that a wire model does not have.
pub const EXT0135: Code = Code::note("EXT0135");
/// A wire model does not know how much longer than drawn the metal is at an end.
pub const EXT0136: Code = Code::warning("EXT0136");
/// The totals of some nets are too small, because what has no value counts as 0.
pub const EXT0137: Code = Code::warning("EXT0137");
/// A wire model does not know how far a neighbour acts past its end.
pub const EXT0138: Code = Code::warning("EXT0138");
/// A pin or I/O pin has no shape.
pub const EXT0113: Code = Code::warning("EXT0113");
/// A metal layer has no horizontal or vertical preferred direction.
pub const EXT0114: Code = Code::warning("EXT0114");
/// A metal layer has no pitch or no width.
pub const EXT0115: Code = Code::warning("EXT0115");
/// A metal has no resistance table in the rules.
pub const EXT0116: Code = Code::warning("EXT0116");
/// A metal layer has no pitch, so it has no diagonal capacitance.
pub const EXT0117: Code = Code::warning("EXT0117");
/// Coupling capacitance is added to the capacitance to ground.
pub const EXT0108: Code = Code::note("EXT0108");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EXT0001,
        summary: "no library set for the extraction",
        explanation: "The extraction takes the layers, the via resistances and the database unit from the library set of the design, and none is loaded. Load the libraries first. Severity: error.",
    },
    CodeInfo {
        code: EXT0002,
        summary: "database unit other than 1000 per micron",
        explanation: "The pattern tables of the rules file give their values per database unit of 1 nm, which the rules reader converts as 1000 units per micron. A library with another unit cannot use them. The message names the unit. Severity: error.",
    },
    CodeInfo {
        code: EXT0101,
        summary: "layer without a metal number",
        explanation: "A wire is on a layer that the mapping of routing layers to metals of the rules file does not number, so no table applies and the wires of that layer get no capacitance. Their resistance is still extracted. The message names the net (the first one and how many more), and the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0102,
        summary: "no pattern table row for a wire piece",
        explanation: "The rules file has no table, or an empty one, for the metal and the neighbourhood (the metal below and above) of a wire piece, and no simpler table stands in. The capacitance of those pieces is 0. The message names the net (the first one and how many more), the metal and the neighbourhood. Severity: warning.",
    },
    CodeInfo {
        code: EXT0103,
        summary: "simpler pattern table used",
        explanation: "The rules file has no table for the metal below and above a wire piece together, so the table with the metal below only, the one with the metal above only or the one over the substrate is used. The message names the net (the first one and how many more) and both neighbourhoods. Severity: note.",
    },
    CodeInfo {
        code: EXT0104,
        summary: "routing layer without a resistance",
        explanation: "The library gives no resistance per micron for a routing layer that has wires, so those wires get a resistance of 0. The message names the net (the first one and how many more) and the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0105,
        summary: "via without a resistance",
        explanation: "The library gives no resistance for a via, neither its own nor one per cut of its cut layer, so the via gets a resistance of 0. The message names the net (the first one and how many more) and the via. Severity: warning.",
    },
    CodeInfo {
        code: EXT0106,
        summary: "route segment left out of the extraction",
        explanation: "A segment is neither horizontal nor vertical, or is on a layer the library set lacks, or a via has a definition that is not there. It is left out of its network. The message names the net (the first one and how many more). Severity: warning.",
    },
    CodeInfo {
        code: EXT0107,
        summary: "pin without a point left out of a network",
        explanation: "An instance pin or an I/O pin has no point (the instance is unplaced, the cell has no shape for the pin, the I/O pin is unplaced), so it is not a node of the network of its net. The message names the net (the first one and how many more). Severity: note.",
    },
    CodeInfo {
        code: EXT0108,
        summary: "coupling folded into ground capacitance",
        explanation: "The extraction adds the coupling capacitance between wires to the capacitance to ground of the node, so the networks have no coupling capacitors and the total capacitance of a net counts each coupling in full. Severity: note.",
    },
    CodeInfo {
        code: EXT0109,
        summary: "pin touches no wire of its net",
        explanation: "An instance pin or an I/O pin touches no wire and no via pad of its net on the layers of its shapes, so it is not a node of the network and its net is not joined to it. The wire may be on another layer, or end short of the pin, or the net may be unrouted. The message names the net (the first one and how many more) and the first pin. Severity: warning.",
    },
    CodeInfo {
        code: EXT0113,
        summary: "pin without a shape",
        explanation: "An instance pin or an I/O pin has no shape (the cell has no geometry for the pin, or the I/O pin has no layer), so there is nothing that can touch a wire and it is not a node of the network. The message names the net (the first one and how many more) and the first pin. Severity: warning.",
    },
    CodeInfo {
        code: EXT0110,
        summary: "shapes of a net in more than one piece",
        explanation: "The wires, vias and connections of a net do not touch into one piece: two groups of shapes have no shape of one layer that touches the other and no via between them. The network then has more than one tree, and the timer cannot use it as the wiring of one net. The message names the net (the first one and how many more) and the number of pieces of the first. Severity: warning.",
    },
    CodeInfo {
        code: EXT0111,
        summary: "wire narrower than the narrowest table",
        explanation: "A wire is narrower than the narrowest table of the rules file for its metal and neighbourhood, so that table is used and the capacitance per length is the one of a wider wire. The message names the net (the first one and how many more), the metal, the neighbourhood and the width. Severity: note.",
    },
    CodeInfo {
        code: EXT0114,
        summary: "layer without a preferred direction",
        explanation: "The metal above and below a wire is found on a grid whose cell is the pitch across the tracks of the layer and its width along them, and a layer with no horizontal or vertical preferred direction has no across or along. Its grid takes the smaller of its two pitches on both axes. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0115,
        summary: "layer without a pitch or a width",
        explanation: "The metal above and below a wire is found on a grid whose cell is the pitch of the layer across the tracks and its width along them, and the library gives the layer no pitch or no width. Its metal is taken as it is, not rounded to a grid, so it counts less metal above and below than the reference extraction would. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0117,
        summary: "layer without a pitch has no diagonal capacitance",
        explanation: "The diagonal capacitance is measured between wires on the tracks of a layer and the tracks of the layers above it, and a layer with no pitch in the library has no tracks. Its wires are neither the source nor the target of a diagonal capacitance, so the diagonal term of the nets on it is 0 or lower than the reference extraction gives. The neighbours of such a layer are searched within the largest spacing of the tables, not within ten tracks. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0116,
        summary: "metal without a resistance table",
        explanation: "The resistance of a wire comes from the table `RESOVER 0` of the rules file for its metal at the default width of its layer, and the rules have none, or an empty one. The wires of that layer take the resistance per micron of the library, scaled by the default width over the width of the wire. The message names the layer and the width. Severity: warning.",
    },
    CodeInfo {
        code: EXT0112,
        summary: "power or ground net not extracted",
        explanation: "A net with a power or ground pin of a cell, or with special wiring only, is the supply grid, which is not a signal wire: it is not extracted and has no network. Its shapes still count as neighbours of the wires of other nets. The message names the net (the first one and how many more). Severity: note.",
    },
    CodeInfo {
        code: EXT0003,
        summary: "reach of the wire model is not a length",
        explanation: "A wire model says how far a wire beside another one is its neighbour, per metal, and the value is negative, not a number or larger than any design, so the neighbours cannot be searched. The message names the metal, its layer and the value. Severity: error.",
    },
    CodeInfo {
        code: EXT0118,
        summary: "no capacitance in the wire model",
        explanation: "The wire model has no answer for the neighbourhood of some pieces of wire: a width, a gap, a mask or a crossing pattern outside what it was made for, or a layer without a metal number. The pieces get no capacitance to ground and no coupling from their own side, so the capacitance of the net is too low. The message names the net (the first one and how many more), the layer, the reason of the model, the length of these pieces and the width and gaps of the first. Severity: warning.",
    },
    CodeInfo {
        code: EXT0119,
        summary: "no resistance in the wire model",
        explanation: "The wire model has no resistance for some pieces of wire. They take the resistance per micron of the library, scaled by the default width over the width of the wire, or 0 with `EXT0104` when the library has none. The message names the net (the first one and how many more), the layer, the reason of the model, the length of these pieces and the width and gaps of the first. Severity: warning.",
    },
    CodeInfo {
        code: EXT0120,
        summary: "no via resistance in the wire model",
        explanation: "The wire model has no resistance for the cuts of a via. The via takes the resistance of the library, or 0 with `EXT0105` when the library has none. The message names the net (the first one and how many more), the via and the reason of the model. Severity: warning.",
    },
    CodeInfo {
        code: EXT0121,
        summary: "wire that the model does not cover",
        explanation: "A part of the wire of a layer has no answer in the wire model (`EXT0118`, `EXT0119`). The message names the layer, the length of the wires of the extracted nets on it, and the length and the share without a capacitance and without a resistance. Severity: warning.",
    },
    CodeInfo {
        code: EXT0004,
        summary: "layer of the design not in the model file",
        explanation: "The wire layers of an interconnect model file are matched to the routing layers of the design by name, never by position: by the name in the file, or else by the one that the file gives for LEF files (`aliases`). For a name that is needed there is no layer, or several have it in LEF files. The message gives the names and the layers of the file. Give the name in the file for the layer (`layer_map` of `route.extract`), or use the model file of the technology. Severity: error.",
    },
    CodeInfo {
        code: EXT0122,
        summary: "next metal is another one in the model file",
        explanation: "The tables of crossing wires of an interconnect model file are for the next routing layer of the file, and the next metal of the design is another layer. The design leaves out a layer that the file has between the two, the order of the layers differs, or a property of the layer is not modelled in the file. Pieces of wire with crossing wires on that side have no answer (`EXT0118`). The message names the layer, the side and both next layers. Severity: warning.",
    },
    CodeInfo {
        code: EXT0123,
        summary: "an end takes more from a net than its wire has to it",
        explanation: "Near the end of a wire some metal gets less than the same length of an endless wire would give it, so a wire model gives an end a capacitance below 0 to it. That is added to what the wire has to the same net. Where the sum is still below 0 the net gets nothing and ground the difference. Where the sum to ground is then below 0 itself, as for a short pad, it is 0 and the couplings of the net give what is missing, each by its size. So the total of the net stays what the model says. Only a total below 0 is 0. The message gives the number of such sums of a net to another one, all of them together and the largest with the net of its wire, and the same for the sums to ground and for the totals. Only what is left after all pieces and ends of a net is judged. A large one is an error of the model. Severity: note.",
    },
    CodeInfo {
        code: EXT0124,
        summary: "no capacitance for wire ends in the model",
        explanation: "The end of a wire has more capacitance than its length gives. The wire model has no number for that on a layer, or one that is not usable, so the ends of the wires add nothing. The capacitance is too low, most for short nets. The message names the net (the first one and how many more), the layer, the reason of the model and the number of ends. The output `model.no_cap_ends` of `route.extract` has the number for all. Severity: warning.",
    },
    CodeInfo {
        code: EXT0125,
        summary: "neighbour past its end taken at the least gap",
        explanation: "With a wire model a neighbour acts a little past the end of its metal. A wire that ends before another one begins can be nearly in line with it, closer to its side than the smallest spacing, and the model has no answer for such a gap. The part past the end is then taken at the smallest spacing of the layer. This is an assumption that no solve backs. Metal that is drawn this close beside a wire is `EXT0126`. The message names the layer, the length of wire beside such parts and the length of all its wires. Severity: note.",
    },
    CodeInfo {
        code: EXT0126,
        summary: "metal closer to a wire than the smallest spacing",
        explanation: "A wire model has no value for a gap below the smallest spacing of the layer. Metal of another net, of the net itself or of a cell is closer to a wire here, as where a cell has an obstruction around its pin, or where a route breaks the rule. It is taken at the smallest spacing, so the coupling to it is too low. The message gives the layer and the length of wire. Check the design rules when wires are long. Severity: note.",
    },
    CodeInfo {
        code: EXT0127,
        summary: "shape of a cell without a mask around a wire",
        explanation: "A pin or obstruction of a placed cell has no mask on a layer with several, and a wire model needs one. As a neighbour of a wire with a mask it is taken on the other one of the first two masks, below or above it on the one that the next shape along the wire does not have. The message gives the layer of the wire and the length of wire with such a shape beside, below or above it. Give the shapes a mask in the LEF file. Severity: note.",
    },
    CodeInfo {
        code: EXT0128,
        summary: "obstructions for the router only",
        explanation: "An obstruction of a cell with the spacing 0 (`LAYER ... SPACING 0` in `OBS`) may be touched by other shapes, so it stands for no metal and only keeps the router out. The extraction with a wire model leaves these shapes out. The message gives the layer and the number of placed shapes. Severity: note.",
    },
    CodeInfo {
        code: EXT0129,
        summary: "two metals in a row with the same direction",
        explanation: "A wire model takes the metal next to a wire as crossing wires and gives the coupling to the wires behind them. Two routing layers in a row have the same direction here, so the one does not cross the other. For a wire whose next two metals on a side include such a pair, the second one is taken as a solid plate there, without a coupling to its wires. The message names the two layers. Severity: note.",
    },
    CodeInfo {
        code: EXT0130,
        summary: "metal two layers away taken as a solid plate",
        explanation: "The model file does not say how much of a plate the wires two layers away from a wire are, for all layers, or for the layer in the message with the reason and the length of wire. They are taken as a solid plate there, which is too much where the layer is sparse, and the capacitance goes to ground instead of to the nets of these wires. Use a model file with its second layers. Severity: note.",
    },
    CodeInfo {
        code: EXT0131,
        summary: "no capacitance for the cuts of a via in the model",
        explanation: "The cuts of a via have capacitance to what is around them, in addition to that of the two pads. The wire model has numbers for the cuts of some vias and none for this one, so its cuts add nothing. The value is small for each via, so it counts most for short nets, which are too low then. The message names the net (the first one and how many more), the via, the reason and the number of vias. The output `model.no_cap_cuts` of `route.extract` has the number for all. Severity: warning.",
    },
    CodeInfo {
        code: EXT0132,
        summary: "couplings by node that the extraction did not keep",
        explanation: "An extraction with a wire model keeps the couplings of a net as sums by other net and by node, unless a SPEF file is asked for, because a supply net can have very many of them. Something needs each coupling with its node. Run `route.extract` with the parameter `spef`. Severity: error.",
    },
    CodeInfo {
        code: EXT0133,
        summary: "metal ahead of an end of a wire not in the model",
        explanation: "The end of a wire has a coupling to metal of its own layer ahead of it. The model file has no patterns for that, or one of them has no result, so the end is taken as if nothing were ahead of it. It keeps its other capacitance. What is missing is the coupling of an end close to other metal, which counts most for short nets. The message names the net (the first one and how many more), the layer, the reason of the model and the number of ends. The output `model.no_ahead_ends` of `route.extract` has the number for all. Use a model file with these patterns. Severity: warning.",
    },
    CodeInfo {
        code: EXT0134,
        summary: "cuts of a via on a pin of a length that the model does not have",
        explanation: "What the cuts of a via add where they stand on a pin of a cell depends on how far the pin goes past the cut. The wire model has pins of one length for this via, and the value for them is taken, so it can be too high or too low. The value is small for each via and counts most for short nets. The message names the net (the first one and how many more), the via and the number of vias. The output `model.other_pin_cuts` of `route.extract` has the number for all. Use a model file with a pin that ends and one that goes on. Severity: warning.",
    },
    CodeInfo {
        code: EXT0135,
        summary: "metal next to a wire with a size that the model does not have",
        explanation: "The metal on the next layer below or above a wire is wider or narrower than what the model file was made with, or closer together. A corner or a part of a pad that sticks out counts as narrow metal too. The model takes the nearest size that it has, so there is a value, but nobody has checked it at that size. The message gives the length of such wire of the whole run, with metal below and with metal above. The output `model.nearest_size` of `route.extract` has it by layer. Severity: note.",
    },
    CodeInfo {
        code: EXT0136,
        summary: "length of the end of metal not in the model",
        explanation: "The metal of a wire ends elsewhere than it is drawn, and a model file says by how much for each layer, and where a layer has several masks for each of them. It has no number for some ends here, as for a mask without a table. Such an end is incomplete: the charge that the model has for the end is added, and that of the missing length is not, and for other nets the metal ends where it is drawn. The message names the layer, the reason of the model and the number of ends, of all nets with wires. The output `model.no_length_ends` of `route.extract` has the number for all. Use a model file with these tables. Severity: warning.",
    },
    CodeInfo {
        code: EXT0137,
        summary: "totals of nets that are too small",
        explanation: "The wire model has no value for a piece of wire (`EXT0118`), an end (`EXT0124`), the metal ahead of an end (`EXT0133`), how much longer than drawn an end is (`EXT0136`) or the cuts of a via (`EXT0131`) of some nets. What has no value counts as 0, so the total capacitance of these nets is too small, by an amount that nobody knows. Do not use their totals, nor delays from them. The message gives the number of these nets, the number of all extracted nets and the first of them. The output `model.too_small_nets` of `route.extract` has the number too, so a script can stop. Use a model file that covers the design in this corner. Severity: warning.",
    },
    CodeInfo {
        code: EXT0138,
        summary: "no number for how far a neighbour acts past its end",
        explanation: "A neighbour of a wire acts a little past its own end. The wire model has no number for that on a layer, or one that is not usable, so the neighbours act only as far as they are drawn. Beside such an end the wire couples a little less to the neighbour and a little more to other metal. Every end has its own charge, so this alone does not count for `EXT0137`. The message names the net (the first one and how many more), the layer, the reason of the model and the number of ends of neighbours. The output `model.no_past_ends` of `route.extract` has the number for all. Severity: warning.",
    },
];
