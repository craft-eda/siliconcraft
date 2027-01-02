//! The declared Vt class of the Liberty files of a build (`lib.build` `vt_classes`).
//!
//! A kit whose cell LEF files carry no implant layers declares the class of each Liberty file
//! by a label; every cell of the file gets it in `Master::vt_class`. The label is a name, not a
//! rank: no order of classes is read from it. A label is checked against the implant layers
//! the LEF obstructions give, where there are any (`LB0159`).

use std::collections::{BTreeMap, BTreeSet};

use craft_db::library::model::{Layer, LayerKind, Master};

use crate::codes::{LB0158, LB0159};
use crate::ctx::Ctx;

/// Checks the labels against the files: none, or one non-empty label for each file.
pub(crate) fn check_labels(labels: &[String], files: usize, ctx: &mut Ctx) -> bool {
    if labels.is_empty() {
        return true;
    }
    if labels.len() != files {
        ctx.emit(
            LB0158,
            format!(
                "{} Vt class labels for {files} Liberty files: give none, or one for each file in the order liberty, extra_liberty",
                labels.len()
            ),
            None,
        );
        return false;
    }
    if let Some(i) = labels.iter().position(|l| l.trim().is_empty()) {
        ctx.emit(
            LB0158,
            format!("the Vt class label of Liberty file {} is empty", i + 1),
            None,
        );
        return false;
    }
    true
}

/// Sets `vt_class` of the masters of the cells of one Liberty file to its `label`, when the
/// build declares one; `masters` are sorted by name.
pub(crate) fn apply(label: Option<&String>, lib: &craft_liberty::Library, masters: &mut [Master]) {
    let Some(label) = label else {
        return;
    };
    for cell in &lib.cells {
        if let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) {
            masters[i].vt_class = Some(label.clone());
        }
    }
}

/// The implant layer names of the obstructions of a cell, sorted and each once.
fn implants(m: &Master, layers: &[Layer]) -> Vec<String> {
    let mut v: Vec<String> = m
        .obstructions
        .iter()
        .filter_map(|s| layers.get(s.layer.raw() as usize))
        .filter(|l| l.kind == LayerKind::Implant)
        .map(|l| l.name.clone())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// `LB0159` when the labels and the implant layers of the cells disagree: the cells of one label
/// with implant layers must all have the same set, and two labels must not share a set.
pub(crate) fn check_against_implants(masters: &[Master], layers: &[Layer], ctx: &mut Ctx) {
    let mut by_label: BTreeMap<&str, BTreeSet<Vec<String>>> = BTreeMap::new();
    for m in masters {
        let Some(label) = m.vt_class.as_deref() else {
            continue;
        };
        let set = implants(m, layers);
        if !set.is_empty() {
            by_label.entry(label).or_default().insert(set);
        }
    }
    let mut owner: BTreeMap<&Vec<String>, &str> = BTreeMap::new();
    for (label, sets) in &by_label {
        if sets.len() > 1 {
            let shown: Vec<String> = sets.iter().map(|s| s.join("+")).collect();
            ctx.emit(
                LB0159,
                format!(
                    "the cells of Vt class `{label}` have different implant layers ({}) in their LEF obstructions",
                    shown.join(", ")
                ),
                None,
            );
        }
        for s in sets {
            if let Some(other) = owner.insert(s, label) {
                ctx.emit(
                    LB0159,
                    format!(
                        "the Vt classes `{other}` and `{label}` have the same implant layers ({}) in their LEF obstructions",
                        s.join("+")
                    ),
                    None,
                );
            }
        }
    }
}
