//! The model of an `OpenRCX` rules file.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The neighbourhood a table describes. A metal is a routing layer number from 1 (the lowest
/// routing layer); a layer below the lowest one is `0`, the substrate.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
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

impl std::fmt::Display for Context {
    /// The text of a context, as the rules file writes it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Context::ResOver => f.write_str("RESOVER"),
            Context::Over { below } => write!(f, "OVER {below}"),
            Context::Under { above } => write!(f, "UNDER {above}"),
            Context::DiagUnder { above } => write!(f, "DIAGUNDER {above}"),
            Context::OverUnder { below, above } => write!(f, "OVER {below} UNDER {above}"),
        }
    }
}

impl Context {
    /// The contexts to try for a piece of wire with the metal `below` it (0 for the substrate)
    /// and the metal `above` it, the exact one first and the simpler ones after it: the tables
    /// of a file do not have every pair of metals.
    #[must_use]
    pub fn candidates(below: u8, above: Option<u8>) -> Vec<Context> {
        let mut v = Vec::new();
        match above {
            Some(a) if below > 0 => {
                v.push(Context::OverUnder { below, above: a });
                v.push(Context::Over { below });
                v.push(Context::Under { above: a });
            }
            Some(a) => v.push(Context::Under { above: a }),
            None => v.push(Context::Over { below }),
        }
        v.push(Context::Over { below: 0 });
        v.dedup();
        v
    }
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
/// interconnect of 12.8 ohm per square, which is 75 ohm/um). All of this assumes 1000 database
/// units per um (`dbFactor` 1 in `OpenRCX` terms).
///
/// In a `RESOVER` row the fields hold other things: `coupling` is the first width in um (not a
/// capacitance, not converted), `dist_um` is the second width in um, `fringe` and `res` as in
/// the other rows.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
///
/// Build one with [`read`](fn@crate::read) or [`Rules::from_tables`], which builds the index
/// that [`Rules::lookup`] uses; the tables are not changed afterwards.
///
/// Stored data (`Serialize`, `Deserialize`, `JsonSchema`) is the tables and the header; the index
/// is built again on load, so a stored copy looks up as the original does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "RulesData", into = "RulesData")]
#[schemars(with = "RulesData")]
pub struct Rules {
    /// The number of routing layers (`LayerCount`).
    pub layer_count: u8,
    /// `DIAGMODEL ON`: the file has diagonal tables.
    pub diag_model: bool,
    /// The section headers of the file.
    pub sections: SectionCounts,
    /// The tables in the order of the file.
    pub tables: Vec<Table>,
    /// For each metal and context, the indices of its tables in `tables` by increasing width;
    /// of equal widths only the first in the file. Built by [`Rules::from_tables`].
    pub(crate) index: BTreeMap<(u8, Context), Vec<usize>>,
}

/// The stored form of [`Rules`]: everything but the lookup index.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
struct RulesData {
    layer_count: u8,
    diag_model: bool,
    sections: SectionCounts,
    tables: Vec<Table>,
}

impl From<RulesData> for Rules {
    fn from(d: RulesData) -> Self {
        Rules::from_tables(d.layer_count, d.diag_model, d.sections, d.tables)
    }
}

impl From<Rules> for RulesData {
    fn from(r: Rules) -> Self {
        RulesData {
            layer_count: r.layer_count,
            diag_model: r.diag_model,
            sections: r.sections,
            tables: r.tables,
        }
    }
}

impl Rules {
    /// The largest spacing of the tables in um, the row that a wire with no neighbour in
    /// reach takes. The rows of a `RESOVER` table hold widths, not spacings.
    #[must_use]
    pub fn far_um(&self) -> f64 {
        self.tables
            .iter()
            .filter(|t| t.context != Context::ResOver)
            .flat_map(|t| t.rows.iter().map(|r| r.dist_um))
            .fold(0.0_f64, f64::max)
    }

    /// Rules with the index of the lookup built from `tables`.
    #[must_use]
    pub fn from_tables(
        layer_count: u8,
        diag_model: bool,
        sections: SectionCounts,
        tables: Vec<Table>,
    ) -> Self {
        let mut index: BTreeMap<(u8, Context), Vec<usize>> = BTreeMap::new();
        for (i, t) in tables.iter().enumerate() {
            index.entry((t.metal, t.context)).or_default().push(i);
        }
        for ids in index.values_mut() {
            // Stable: equal widths stay in file order, and the first of them is kept.
            ids.sort_by(|&a, &b| tables[a].width_um.total_cmp(&tables[b].width_um));
            ids.dedup_by(|b, a| tables[*a].width_um.total_cmp(&tables[*b].width_um).is_eq());
        }
        Self {
            layer_count,
            diag_model,
            sections,
            tables,
            index,
        }
    }
}
