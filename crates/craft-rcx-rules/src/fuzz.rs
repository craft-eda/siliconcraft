//! The fuzz entry of the rules reader.

use crate::read;

/// Reads `data` and looks up every row of every table of a good result; neither may panic on
/// any input.
pub fn rules(data: &[u8]) {
    let Ok((rules, _)) = read(data, "fuzz.rules") else {
        return;
    };
    for t in &rules.tables {
        for row in &t.rows {
            let _ = rules.lookup(t.metal, t.context, t.width_um, row.dist_um);
        }
    }
}
