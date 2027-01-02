//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// A layer map file that is not a readable technology file, or has a bad `layer_map` string or unit.
pub const GDS0001: Code = Code::error("GDS0001");
/// An element of the layer map file that the reader does not know.
pub const GDS0002: Code = Code::error("GDS0002");
/// Elements of the layer map file that the reader ignores (note, folded).
pub const GDS0003: Code = Code::note("GDS0003");
/// A layer and purpose the design uses that the layer map does not map.
pub const GDS0004: Code = Code::error("GDS0004");
/// A cell master without a structure in the cell stream files.
pub const GDS0005: Code = Code::error("GDS0005");
/// A cell stream file that is not a valid stream.
pub const GDS0006: Code = Code::error("GDS0006");
/// Database units of a layer map or a cell stream file that differ from the design.
pub const GDS0007: Code = Code::error("GDS0007");
/// A structure name defined twice in the output.
pub const GDS0010: Code = Code::error("GDS0010");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: GDS0001,
        summary: "layer map file cannot be read",
        explanation: "The layer map is a KLayout technology file. The file cannot be read, is not \
                      XML, has no `technology`, `reader-options` and `lefdef` elements in that \
                      nesting, has no `layer-map` string or `dbu`, or a `layer_map` entry is not \
                      `'name : layer/datatype'` with numbers from 0 to 32767. Fix the file. \
                      Severity: error.",
    },
    CodeInfo {
        code: GDS0002,
        summary: "unknown element in the layer map file",
        explanation: "An element of `technology`, `reader-options` or `lefdef` is not in the \
                      construct table of the reader, so its meaning for the layer map is \
                      unknown. The coverage page lists the known elements. The reader never \
                      skips an unknown element. Severity: error.",
    },
    CodeInfo {
        code: GDS0003,
        summary: "elements of the layer map file ignored",
        explanation: "The layer map file has elements that carry no layer map data the writer \
                      uses (what to produce, property names, other formats). One note lists \
                      them with their count. Severity: note.",
    },
    CodeInfo {
        code: GDS0004,
        summary: "layer and purpose without a layer map entry",
        explanation: "The design has a shape, a via, an I/O pin or a label on a layer whose name \
                      with the suffix of the purpose (the message names both) is not in the \
                      `layer_map` string, or the file lacks the element that gives the suffix \
                      of the purpose, or the boundary layer it names is not mapped. Add the \
                      entry to the layer map or use the layer map of the technology. Nothing \
                      is written. Severity: error.",
    },
    CodeInfo {
        code: GDS0005,
        summary: "cell master without a structure",
        explanation: "A library cell the design places has no structure of its name in the cell \
                      stream files, so the output could not be self-contained. Name the stream \
                      file of the cell in `cells`. One diagnostic per cell. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: GDS0006,
        summary: "cell stream file is not a valid stream",
        explanation: "A cell stream file has a record shorter than its header, longer than the \
                      file, with an odd length, a structure that does not end, a missing \
                      `UNITS` record or no `ENDLIB`. The message names the file and the byte \
                      offset. Severity: error.",
    },
    CodeInfo {
        code: GDS0007,
        summary: "database units differ from the design",
        explanation: "The `dbu` of the layer map file or the units of a cell stream file give \
                      another number of database units per micron than the loaded library set. \
                      Coordinates would be scaled wrongly, and the writer never rescales. Use \
                      files of the same technology. Severity: error.",
    },
    CodeInfo {
        code: GDS0010,
        summary: "structure name defined twice",
        explanation: "Two cell stream files, or a cell file and a via definition, define a \
                      structure of the same name. The output would hold two structures of one \
                      name and a reader would take one of them. Rename the via or drop the \
                      duplicate. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn gds_reader_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("GDS"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 8);
    }
}
