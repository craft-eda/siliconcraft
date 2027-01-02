//! The constraint file in database units of the netlist part: the form the checks and resolve
//! work on. [`convert`] makes it from the file, every length in microns checked to be a whole
//! number of database units within the 32-bit range (`BLK0034`).

use craft_core::geom::Orient;
use craft_core::units::DbuPerMicron;
use sc_bundle::{BlockKind, Routing};

use crate::file::clip;
use crate::model::{self as m, Anchor, ArrayMirror, Corner};
use crate::{Diag, codes};

/// A constraint file in database units.
#[derive(Debug, Clone, PartialEq)]
pub struct Constraints {
    /// The utilisation limit of the file.
    pub max_utilisation: Option<f64>,
    /// The masters.
    pub master: Vec<Master>,
    /// The blocks.
    pub block: Vec<Block>,
    /// The blockages.
    pub blockage: Vec<Blockage>,
    /// The macro rules.
    pub macro_rule: Vec<m::MacroRule>,
    /// The macro arrays.
    pub macro_array: Vec<MacroArray>,
}

/// A master.
#[derive(Debug, Clone, PartialEq)]
pub struct Master {
    /// The name.
    pub name: String,
    /// A rectangle.
    pub size: Option<[i32; 2]>,
    /// A rectilinear shape.
    pub boxes: Option<Vec<[i32; 4]>>,
    /// The routing policy.
    pub routing: Option<Routing>,
}

/// A block.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// The path.
    pub path: String,
    /// Hard or soft.
    pub kind: BlockKind,
    /// The lower-left corner of the bounding box.
    pub at: [i32; 2],
    /// The master.
    pub master: Option<String>,
    /// A rectangle.
    pub size: Option<[i32; 2]>,
    /// A rectilinear shape.
    pub boxes: Option<Vec<[i32; 4]>>,
    /// The orientation.
    pub orient: Option<Orient>,
    /// The density cap.
    pub density_cap: Option<f64>,
    /// The routing policy.
    pub routing: Option<Routing>,
    /// The utilisation limit.
    pub max_utilisation: Option<f64>,
}

/// A blockage.
#[derive(Debug, Clone, PartialEq)]
pub struct Blockage {
    /// The box.
    pub r#box: [i32; 4],
    /// The density cap.
    pub density_cap: f64,
}

/// An island.
#[derive(Debug, Clone, PartialEq)]
pub struct Island {
    /// The corner point.
    pub at: [i32; 2],
    /// Which corner it is.
    pub corner: Corner,
    /// Rows.
    pub rows: u32,
    /// Columns.
    pub cols: u32,
    /// The step.
    pub pitch: Option<[i32; 2]>,
    /// The gap.
    pub channel: Option<[i32; 2]>,
    /// Column offsets.
    pub xs: Option<Vec<i32>>,
    /// Row offsets.
    pub ys: Option<Vec<i32>>,
    /// Places filled.
    pub count: Option<u32>,
    /// Alternate mirroring.
    pub mirror: ArrayMirror,
    /// The orientation of the first row and column.
    pub orient: Option<Orient>,
}

/// A macro array.
#[derive(Debug, Clone, PartialEq)]
pub struct MacroArray {
    /// The block.
    pub block: String,
    /// The path of its macros.
    pub path: String,
    /// The macro size it takes.
    pub size: Option<[i32; 2]>,
    /// Block or die.
    pub anchor: Anchor,
    /// The islands.
    pub island: Vec<Island>,
}

/// Lengths of one table converted, with the faults recorded.
struct Conv<'a> {
    units: DbuPerMicron,
    d: &'a mut Vec<Diag>,
}

impl Conv<'_> {
    fn one(&mut self, place: &str, key: &str, v: f64) -> i32 {
        match self.units.to_dbu(v) {
            Ok(x) if v.is_finite() => x,
            _ => {
                self.d.push(Diag::new(
                    codes::OFF_GRID,
                    format!(
                        "{place}.{key} has {v} um, which is not a whole number of database units ({} per micron) within the 32-bit range",
                        self.units.get()
                    ),
                ));
                0
            }
        }
    }
    fn arr<const N: usize>(&mut self, place: &str, key: &str, v: [f64; N]) -> [i32; N] {
        v.map(|x| self.one(place, key, x))
    }
    fn list<const N: usize>(&mut self, place: &str, key: &str, v: &[[f64; N]]) -> Vec<[i32; N]> {
        v.iter().map(|x| self.arr(place, key, *x)).collect()
    }
    fn flat(&mut self, place: &str, key: &str, v: &[f64]) -> Vec<i32> {
        v.iter().map(|x| self.one(place, key, *x)).collect()
    }
}

/// The file `c` in database units of `units`; the values off the grid are `BLK0034` in `d`
/// (and 0 in the result, which is then not used).
#[must_use]
pub fn convert(c: &m::Constraints, units: DbuPerMicron, d: &mut Vec<Diag>) -> Constraints {
    let mut k = Conv { units, d };
    let master = c
        .master
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let p = format!("master[{i}]");
            Master {
                name: x.name.clone(),
                size: x.size_um.map(|v| k.arr(&p, "size_um", v)),
                boxes: x.boxes_um.as_deref().map(|v| k.list(&p, "boxes_um", v)),
                routing: x.routing,
            }
        })
        .collect();
    let block = c
        .block
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let p = format!("block[{i}] ({})", clip(&x.path));
            Block {
                path: x.path.clone(),
                kind: x.kind,
                at: k.arr(&p, "at_um", x.at_um),
                master: x.master.clone(),
                size: x.size_um.map(|v| k.arr(&p, "size_um", v)),
                boxes: x.boxes_um.as_deref().map(|v| k.list(&p, "boxes_um", v)),
                orient: x.orient,
                density_cap: x.density_cap,
                routing: x.routing,
                max_utilisation: x.max_utilisation,
            }
        })
        .collect();
    let blockage = c
        .blockage
        .iter()
        .enumerate()
        .map(|(i, x)| Blockage {
            r#box: k.arr(&format!("blockage[{i}]"), "box_um", x.box_um),
            density_cap: x.density_cap,
        })
        .collect();
    let macro_array = c
        .macro_array
        .iter()
        .enumerate()
        .map(|(i, a)| MacroArray {
            block: a.block.clone(),
            path: a.path.clone(),
            size: a
                .size_um
                .map(|v| k.arr(&format!("macro_array[{i}]"), "size_um", v)),
            anchor: a.anchor,
            island: a
                .island
                .iter()
                .enumerate()
                .map(|(j, is)| {
                    let p = format!("macro_array[{i}].island[{j}]");
                    Island {
                        at: k.arr(&p, "at_um", is.at_um),
                        corner: is.corner,
                        rows: is.rows,
                        cols: is.cols,
                        pitch: is.pitch_um.map(|v| k.arr(&p, "pitch_um", v)),
                        channel: is.channel_um.map(|v| k.arr(&p, "channel_um", v)),
                        xs: is.xs_um.as_deref().map(|v| k.flat(&p, "xs_um", v)),
                        ys: is.ys_um.as_deref().map(|v| k.flat(&p, "ys_um", v)),
                        count: is.count,
                        mirror: is.mirror,
                        orient: is.orient,
                    }
                })
                .collect(),
        })
        .collect();
    Constraints {
        max_utilisation: c.max_utilisation,
        master,
        block,
        blockage,
        macro_rule: c.macro_rule.clone(),
        macro_array,
    }
}
