//! The model of an `OpenRCX` rules file.

/// The neighbourhood a table describes. A metal is a routing layer number from 1 (the lowest
/// routing layer); a layer below the lowest one is `0`, the substrate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    /// `RESOVER`: a resistance table keyed by two widths (see [`Row`]); the extractor does not
    /// use it for lookups.
    ResOver,
    /// `OVER k`: the wire runs over the metal `below`, `0` for the substrate.
    Over {
        /// The metal below.
        below: u8,
    },
    /// `UNDER k`: the wire runs under the metal `above`.
    Under {
        /// The metal above.
        above: u8,
    },
    /// `DIAGUNDER k`: the diagonal model, the wire runs under the metal `above`.
    DiagUnder {
        /// The metal above.
        above: u8,
    },
    /// `OVER a UNDER b`: the wire has the metal `below` under it and the metal `above` over it.
    OverUnder {
        /// The metal below.
        below: u8,
        /// The metal above.
        above: u8,
    },
}

/// One row of a table, in internal units.
///
/// The file gives lengths in um and the other values per database unit of 1 nm (`OpenRCX`
/// multiplies by the length in database units, `extmeasure_calc.cpp: calcRes`, `len *
/// rc->getFringe()`, and reads the values with `dbFactor` 1 for a technology of 1000 units per
/// um). The reader converts: `coupling` and `fringe` are the file value times 1000 (fF/um),
/// `res` is the file value (the file's ohm/nm times 1000 is ohm/um, and ohm/um over 1000 is
/// kOhm/um, so the value is the same). The source does not state these units; they follow from
/// the rule above and from the values of the sky130hd file (0.068 for a 0.17 um local
/// interconnect of 12.8 ohm per square, which is 75 ohm/um).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The spacing to the neighbour in um (`DIST` row column 1; in a `RESOVER` row column 2).
    pub dist_um: f64,
    /// The coupling capacitance in fF/um (column 2). In a `RESOVER` row this is column 1, the
    /// first width in um, not converted.
    pub coupling: f64,
    /// The fringe capacitance in fF/um (column 3).
    pub fringe: f64,
    /// The resistance in kOhm/um (column 4).
    pub res: f64,
}

/// A table for one metal, context and wire width.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// The metal, 1 or more.
    pub metal: u8,
    /// The neighbourhood.
    pub context: Context,
    /// The wire width of the table in um (`DIST count n width w`).
    pub width_um: f64,
    /// The rows in the order of the file. Empty when the file gives `DIST count 0`.
    pub rows: Vec<Row>,
}

/// How many section headers of each kind the file has: every `Metal m <kind>` line, with or
/// without a layer number. A header `Metal m OVER a UNDER b` counts as `over`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SectionCounts {
    /// `RESOVER` headers.
    pub res_over: u32,
    /// `OVER` headers.
    pub over: u32,
    /// `UNDER` headers.
    pub under: u32,
    /// `DIAGUNDER` headers.
    pub diag_under: u32,
    /// `OVERUNDER` headers.
    pub over_under: u32,
}

/// The tables of model 0 of a rules file.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    /// The number of routing layers (`LayerCount`).
    pub layer_count: u8,
    /// `DIAGMODEL ON`: the file has diagonal tables.
    pub diag_model: bool,
    /// The section headers of the file.
    pub sections: SectionCounts,
    /// The tables in the order of the file.
    pub tables: Vec<Table>,
}
