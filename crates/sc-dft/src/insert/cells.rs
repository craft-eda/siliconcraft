//! The library cells the insertion adds: an inverter, a 2-input AND and OR for the reset fixes,
//! and a 2-input multiplexer (or an AND-OR cell) for a shared scan out. Each is the smallest
//! usable cell of its function (area, then lowest ID); the caller says which cells are usable.
//! The roles of a multiplexer are found from its function, so a cell with the pins in any order
//! is read right.

use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{Master, MasterClass, PinDirection, PinUse, Repeater};

use sc_netlist_logic::value::{V3, eval};

/// An inverter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Inv {
    pub cell: LibCellId,
    pub input: u16,
    pub output: u16,
}

/// A 2-input gate whose two inputs are interchangeable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Gate2 {
    pub cell: LibCellId,
    pub a: u16,
    pub b: u16,
    pub out: u16,
}

/// The pins of a 2-input multiplexer, `sel ? hi : lo`, or of an AND-OR cell,
/// `(lo & sel_n) | (hi & sel)`, which needs `sel_n` to carry the complement of `sel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MuxPins {
    pub lo: u16,
    pub hi: u16,
    pub sel: u16,
    pub sel_n: Option<u16>,
    pub out: u16,
}

/// A multiplexer cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mux {
    pub cell: LibCellId,
    pub pins: MuxPins,
}

/// The cells of the library the insertion may add.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Kit {
    pub inv: Option<Inv>,
    pub and2: Option<Gate2>,
    pub or2: Option<Gate2>,
    pub mux: Option<Mux>,
}

/// The signal inputs and the one signal output of a combinational cell with its truth table
/// (row `r` has input `k` at bit `k` of `r`), `None` for anything else.
pub(crate) fn table(m: &Master) -> Option<(Vec<u16>, u16, u64)> {
    if m.seq.is_some() || m.class != MasterClass::Core {
        return None;
    }
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    for (i, p) in m.pins.iter().enumerate() {
        if p.use_ != PinUse::Signal {
            continue;
        }
        let ix = u16::try_from(i).ok()?;
        match p.direction {
            PinDirection::Input => ins.push(ix),
            PinDirection::Output => outs.push(ix),
            PinDirection::Inout | PinDirection::Internal => return None,
        }
    }
    let [out] = outs.as_slice() else {
        return None;
    };
    if ins.is_empty() || ins.len() > 4 || m.pins[usize::from(*out)].three_state.is_some() {
        return None;
    }
    let f = m.pins[usize::from(*out)].function.as_ref()?;
    let mut bits = 0u64;
    for row in 0..(1u64 << ins.len()) {
        let v = eval(f, &|p| match ins.iter().position(|&q| q == p) {
            Some(k) => V3::from_bool(row >> k & 1 == 1),
            None => V3::X,
        });
        if v.known()? {
            bits |= 1 << row;
        }
    }
    Some((ins, *out, bits))
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn go(k: usize, cur: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if k == cur.len() {
            out.push(cur.clone());
            return;
        }
        for i in k..cur.len() {
            cur.swap(k, i);
            go(k + 1, cur, out);
            cur.swap(k, i);
        }
    }
    let mut cur: Vec<usize> = (0..n).collect();
    let mut out = Vec::new();
    go(0, &mut cur, &mut out);
    out
}

/// Every way to read the cell as a multiplexer: the pins that fit `sel ? hi : lo` (three
/// inputs) or `(lo & sel_n) | (hi & sel)` (four inputs), in a fixed order.
pub(crate) fn mux_roles(m: &Master) -> Vec<MuxPins> {
    let Some((ins, out, bits)) = table(m) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for perm in permutations(ins.len()) {
        let at = |row: u64, k: usize| row >> perm[k] & 1;
        let ok = match ins.len() {
            3 => (0..8u64).all(|r| {
                let want = if at(r, 2) == 1 { at(r, 1) } else { at(r, 0) };
                bits >> r & 1 == want
            }),
            4 => (0..16u64).all(|r| {
                let want = (at(r, 0) & at(r, 1)) | (at(r, 2) & at(r, 3));
                bits >> r & 1 == want
            }),
            _ => false,
        };
        if !ok {
            continue;
        }
        let p = |k: usize| ins[perm[k]];
        found.push(if ins.len() == 3 {
            MuxPins {
                lo: p(0),
                hi: p(1),
                sel: p(2),
                sel_n: None,
                out,
            }
        } else {
            MuxPins {
                lo: p(0),
                sel_n: Some(p(1)),
                hi: p(2),
                sel: p(3),
                out,
            }
        });
    }
    found
}

impl Kit {
    /// The smallest usable cell of each kind in `libs`.
    pub(crate) fn find(libs: &LibSet, usable: &dyn Fn(&Master) -> bool) -> Kit {
        let mut kit = Kit::default();
        let mut areas = [f64::INFINITY; 4];
        for i in 0..libs.cell_count() {
            let id = LibCellId::new(i);
            let m = libs.master(id);
            if m.class != MasterClass::Core || m.dont_use || !m.special.is_empty() || !usable(m) {
                continue;
            }
            let area = m.area_um2.unwrap_or(f64::MAX);
            if let Some(r) = m.repeater().filter(|r| r.kind == Repeater::Inverter)
                && area < areas[0]
            {
                areas[0] = area;
                kit.inv = Some(Inv {
                    cell: id,
                    input: r.input,
                    output: r.output,
                });
            }
            let Some((ins, out, bits)) = table(m) else {
                continue;
            };
            if let [a, b] = ins.as_slice() {
                let g = Gate2 {
                    cell: id,
                    a: *a,
                    b: *b,
                    out,
                };
                if bits == 0b1000 && area < areas[1] {
                    areas[1] = area;
                    kit.and2 = Some(g);
                }
                if bits == 0b1110 && area < areas[2] {
                    areas[2] = area;
                    kit.or2 = Some(g);
                }
            }
            // A multiplexer wins over an AND-OR cell of any size.
            let roles = mux_roles(m);
            if let Some(&pins) = roles.first() {
                let rank = if pins.sel_n.is_none() { 0.0 } else { 1e12 };
                if area + rank < areas[3] {
                    areas[3] = area + rank;
                    kit.mux = Some(Mux { cell: id, pins });
                }
            }
        }
        kit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permutations_count() {
        assert_eq!(permutations(3).len(), 6);
        assert_eq!(permutations(4).len(), 24);
    }
}
