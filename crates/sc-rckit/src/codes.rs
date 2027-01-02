//! The diagnostic codes of the interconnect model file: those of the file itself (`RCM01xx` and `RCM02xx`,
//! the faults of `sc_rcmodel`) and those of its use here (`RCM03xx`).

use craft_api::diag::{Code, CodeInfo};

/// The text is not valid JSON.
pub const RCM0101: Code = Code::error("RCM0101");
/// More of something than the reader takes.
pub const RCM0102: Code = Code::error("RCM0102");
/// Another format or version.
pub const RCM0103: Code = Code::error("RCM0103");
/// A key that the format does not have.
pub const RCM0104: Code = Code::error("RCM0104");
/// A key is missing.
pub const RCM0105: Code = Code::error("RCM0105");
/// A value of another kind or out of its range.
pub const RCM0106: Code = Code::error("RCM0106");
/// A name without the thing that it names.
pub const RCM0107: Code = Code::error("RCM0107");
/// Two records for the same pattern.
pub const RCM0108: Code = Code::error("RCM0108");
/// A cut with a far pattern whose neighbours are as near as those of the close one.
pub const RCM0109: Code = Code::error("RCM0109");
/// A record that is not used.
pub const RCM0201: Code = Code::warning("RCM0201");
/// Patterns that were solved for another geometry.
pub const RCM0202: Code = Code::warning("RCM0202");
/// The file says that it is not whole.
pub const RCM0203: Code = Code::warning("RCM0203");
/// The file does not have the corner that is asked for.
pub const RCM0301: Code = Code::error("RCM0301");
/// A layer cannot be taken at its nominal resistance.
pub const RCM0302: Code = Code::error("RCM0302");
/// A resistance is that of another temperature.
pub const RCM0303: Code = Code::warning("RCM0303");
/// The file scales the sizes of the design.
pub const RCM0304: Code = Code::error("RCM0304");
/// A thickness that follows the density is taken as the nominal one.
pub const RCM0305: Code = Code::warning("RCM0305");

/// The codes of the faults of `sc_rcmodel`.
const OF_FILE: [Code; 12] = [
    RCM0101, RCM0102, RCM0103, RCM0104, RCM0105, RCM0106, RCM0107, RCM0108, RCM0109, RCM0201,
    RCM0202, RCM0203,
];

/// The code of a fault. A test holds that each has one; any other would be a file that cannot be read.
pub(crate) fn code(of: sc_rcmodel::Code) -> Code {
    let found = OF_FILE.into_iter().find(|c| c.as_str() == of.id);
    found.unwrap_or(RCM0101)
}

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: RCM0101,
        summary: "interconnect model file is not valid JSON",
        explanation: "An interconnect model file is JSON (RFC 8259) in UTF-8. The text breaks its grammar, has a key twice in one object, or has a number that is not finite. The message has the place. Check that the path is that of a model file and that the copy is complete. Severity: error.",
    },
    CodeInfo {
        code: RCM0102,
        summary: "interconnect model file is larger than the limits",
        explanation: "The reader checks the size of a file, its depth, its texts, axes, shapes and the number of its values before it takes memory for them, and this file has more of one of them. The limits are on the page of the format. Severity: error.",
    },
    CodeInfo {
        code: RCM0103,
        summary: "not an interconnect model file of a supported version",
        explanation: "The key `format` is not `interconnect-model`, or `version` is another one than the reader knows. A version changes the meaning of the file, so another one is not read. Severity: error.",
    },
    CodeInfo {
        code: RCM0104,
        summary: "unknown key in the interconnect model file",
        explanation: "The format has no such key at this place. A key that is not understood could change the meaning of the others, so the file is refused; only `notes` can hold anything. The message names the key and its place. Severity: error.",
    },
    CodeInfo {
        code: RCM0105,
        summary: "missing key in the interconnect model file",
        explanation: "The format wants a key at this place, and it is not there. Nothing is filled in: an optional key that is left out has a stated meaning, and this one has none. The message names the key and its place. Severity: error.",
    },
    CodeInfo {
        code: RCM0106,
        summary: "value not valid in the interconnect model file",
        explanation: "A value has another kind than the format says, or is outside its range: a text in place of a number, a size that is not positive, an axis that does not increase, or a list of values that does not fit its axes. The message has the place and the reason. Severity: error.",
    },
    CodeInfo {
        code: RCM0107,
        summary: "name without a target in the interconnect model file",
        explanation: "A corner, a set, a via or a shape names a layer, a set, a source or a via that the file does not have, or a shape of a solved pattern is of a layer that has no metal in the geometry that the pattern was solved for, so nothing says where it lies. The message has the place and the name. Severity: error.",
    },
    CodeInfo {
        code: RCM0108,
        summary: "two records of the interconnect model file for the same pattern",
        explanation: "Two records of one set have the same `per` and the same shapes at the same points, so the file has two values for one question and does not say which one holds. What the boxes are does not matter, but for one case: a wire that ends in a box twice as long as itself is another one than in a longer box. A record of a set that is `like` another one is not such a case: it replaces the record of the other set with the same shapes. The message names both. Severity: error.",
    },
    CodeInfo {
        code: RCM0109,
        summary: "far pattern of a cut with neighbours as near as in the close one",
        explanation: "What a cut adds is read between two patterns, one with close neighbours and one with far ones. In the far one the neighbours have to be further away on both layers that the cut joins, or there is nothing to read between them. Two patterns of one pin in the interconnect model file do not hold this. The message names both. Patterns that are all meant for one distance are no error: there the cut has no answer. Severity: error.",
    },
    CodeInfo {
        code: RCM0201,
        summary: "record of the interconnect model file is not used",
        explanation: "A solved pattern breaks the format: a key in it is unknown or missing, its values do not fit its axes, or a charge is below zero by more than its tolerance. The rest of the file is used. Questions that need the pattern have no answer, and the extraction reports the length of wire without one. Severity: warning.",
    },
    CodeInfo {
        code: RCM0202,
        summary: "corner of the interconnect model file without capacitance",
        explanation: "The patterns of a corner state the digest of the geometry that they were solved for, and the geometry of the corner has another one. Its capacitances would be those of another stack, so the corner has none. Its resistance is not affected. Severity: warning.",
    },
    CodeInfo {
        code: RCM0203,
        summary: "interconnect model file that is not whole",
        explanation: "The one who made the file did not finish it, and the file says so in its key `incomplete`. It is used all the same; what is missing gives no answer where it is needed. The message has the text of the file. Take a finished file before you trust the numbers. Severity: warning.",
    },
    CodeInfo {
        code: RCM0301,
        summary: "corner not in the interconnect model file",
        explanation: "The file has its corners by name, and the one that is asked for is none of them. Another corner is never taken in its place. The message lists the corners of the file. Severity: error.",
    },
    CodeInfo {
        code: RCM0302,
        summary: "layer cannot be taken at its nominal resistance",
        explanation: "`nominal_resistance` lists layers and vias of the model file whose resistance is taken as it is at the nominal temperature, because the file has no temperature coefficients for them. An entry is not in the file, is there twice, has no resistance, or has coefficients, so that its resistance at the temperature is known. The message names the entry and lists those without coefficients. Severity: error.",
    },
    CodeInfo {
        code: RCM0303,
        summary: "resistance at another temperature than asked for",
        explanation: "The wires are for one temperature, and for some layers and vias the model file has a resistance at another one and no temperature coefficients. `nominal_resistance` lists them, so their resistance is taken unchanged. This is not a published value: the metal of wires typically has 0.3 to 0.4 % more resistance per degree, and every delay that uses these layers has the error. The message names the layers and the two temperatures. The build of the library gives it, and every extraction with the library. Severity: warning.",
    },
    CodeInfo {
        code: RCM0304,
        summary: "interconnect model file scales the sizes of the design",
        explanation: "`drawn_scale` is the number that all sizes of a design are multiplied by before a question, for a process that shrinks what is drawn. Only 1 is supported. Severity: error.",
    },
    CodeInfo {
        code: RCM0305,
        summary: "thickness by the density of the metal is not applied",
        explanation: "Polishing leaves the metal of a layer thicker or thinner where more or less of it is around, and the model file says by how much (`thickness_change`). The density around a wire is not measured here, so the resistance and the capacitance of these layers are for the nominal thickness. Where the metal is thinner than that, a wire has more resistance and less capacitance to its neighbours than it gets, and where it is thicker the other way round. The message names the corner and the layers. The build of a library gives it once, and every extraction once. Severity: warning.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::Severity;

    /// Breaks when the reader has a code that is not here, or with another severity.
    #[test]
    fn every_fault_has_its_code() {
        let codes = OF_FILE;
        let here: Vec<(&str, bool)> = codes
            .iter()
            .map(|c| (c.as_str(), c.severity() == Some(Severity::Error)))
            .collect();
        let there: Vec<(&str, bool)> = sc_rcmodel::CODES
            .iter()
            .map(|c| (c.id, c.severity == sc_rcmodel::Severity::Error))
            .collect();
        assert_eq!(here, there);
    }
}
