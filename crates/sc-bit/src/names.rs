//! Pairing keys by name, for comparisons across circuits.
//!
//! Two circuits that come from different passes number their nodes and elements differently,
//! but they agree on names: a port is named, a sequential element is named after the declared
//! name of its bit (`q[5]`), a fixed cell and an instance carry their instance names. A
//! flattened circuit joins the instance path and the name with `/`.

use std::collections::BTreeMap;

use crate::cut::{CutPoint, TriPin};
use crate::ids::{BModuleId, NONE};
use crate::ir::BitIr;
use crate::kind::{BitPortDir, CellKind};

/// The key function of module `m`: the name of the object plus the role of the pin.
///
/// - A port bit is `<name>[<bit>]`.
/// - A sequential element pin is `<name>#<role>`, the role being `Q`, `D`, `Clk`, `En`,
///   `Async`, `Sync`, `Gate` or `Test`.
/// - A fixed cell pin is `<name>#<pin>`, the pin being the master pin index.
/// - An instance pin is `<name>#<pin>`, the pin being its position.
/// - A tri-state port node pin is `<port name>[<bit>]#tri_en` or `#tri_data`.
///
/// A point of another module, a point that does not exist, a nameless element, a pin that
/// the cell does not have and any cell that is not fixed have no key.
pub fn name_key(ir: &BitIr, m: BModuleId) -> impl Fn(&CutPoint) -> Option<String> + '_ {
    name_key_in(ir, m, "")
}

/// As [`name_key`], for a module that is inlined under the instance path `path` (instance
/// names joined with `/`, empty for none): every key gets `<path>/` in front.
pub fn name_key_in<'a>(
    ir: &'a BitIr,
    m: BModuleId,
    path: &str,
) -> impl Fn(&CutPoint) -> Option<String> + 'a {
    let prefix = if path.is_empty() {
        String::new()
    } else {
        format!("{path}/")
    };
    // A tri-state port node is named by the port it drives.
    let mut tri_port: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    // The ports of `m` only: the cost follows the module, not the design.
    for p in ir.ports_of(m).into_iter().map(crate::BPortId::raw) {
        if *ir.ports.dir.get(p) == BitPortDir::TriOut {
            tri_port
                .entry(*ir.ports.driver.get(p))
                .or_insert((*ir.ports.name.get(p), *ir.ports.bit.get(p)));
        }
    }
    move |point| {
        let text = |id: u32| {
            (id < ir.strings.len())
                .then(|| &**ir.strings.get(id))
                .filter(|s| !s.is_empty())
        };
        match *point {
            CutPoint::Port { name, bit } => text(name.raw()).map(|n| format!("{prefix}{n}[{bit}]")),
            CutPoint::Seq { seq, pin } => {
                let s = seq.raw();
                if s >= ir.seqs.node.len() {
                    return None;
                }
                let node = *ir.seqs.node.get(s);
                if node >= ir.nodes.alive.len() || *ir.nodes.module.get(node) != m.raw() {
                    return None;
                }
                let name = text(*ir.seqs.name.get(s))?;
                Some(format!("{prefix}{name}#{}", pin.role()))
            }
            CutPoint::Cell { cell, pin } => {
                let c = cell.raw();
                if c >= ir.cells.alive.len()
                    || *ir.cells.module.get(c) != m.raw()
                    || *ir.cells.kind.get(c) != CellKind::Fixed
                {
                    return None;
                }
                let name = text(*ir.cells.name.get(c))?;
                let (ins, outs) = ir.cell_master_pins(cell);
                (ins.contains(&pin) || outs.contains(&pin)).then(|| format!("{prefix}{name}#{pin}"))
            }
            CutPoint::Inst { inst, pin } => {
                let i = inst.raw();
                if i >= ir.insts.alive.len() || *ir.insts.module.get(i) != m.raw() {
                    return None;
                }
                let name = text(*ir.insts.name.get(i))?;
                Some(format!("{prefix}{name}#{pin}"))
            }
            CutPoint::Tri { tri, pin } => {
                let &(name, bit) = tri_port.get(&tri.raw())?;
                let name = text(name).filter(|_| bit != NONE)?;
                let role = match pin {
                    TriPin::En => "tri_en",
                    TriPin::Data => "tri_data",
                };
                Some(format!("{prefix}{name}[{bit}]#{role}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sc_core::id::LibCellId;

    use super::*;
    use crate::cut::SeqPin;
    use crate::{BInstId, BStrId, BitIr, CellId, DffSpec, SeqId, TriId};

    struct Fix {
        ir: BitIr,
        leaf: BModuleId,
        top: BModuleId,
    }

    fn fix() -> Fix {
        let mut ir = BitIr::new();
        let leaf = ir.add_module("leaf");
        let clk = ir.add_input(leaf, "clk", 0).unwrap();
        let d = ir.add_input(leaf, "d", 0).unwrap();
        let spec = DffSpec {
            clk,
            d,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(leaf, spec, "r[0]", None).unwrap();
        let (_, g) = ir
            .fixed_cell(
                leaf,
                LibCellId::new(3),
                "u_cg",
                &[(4, clk), (2, d)],
                &[6],
                None,
            )
            .unwrap();
        ir.add_output(leaf, "q", 0, q).unwrap();
        ir.add_output(leaf, "g", 0, g[0]).unwrap();
        ir.add_tri_output(leaf, "pad", 3, d, q, LibCellId::new(4))
            .unwrap();
        let top = ir.add_module("top");
        let x = ir.add_input(top, "x", 0).unwrap();
        // The leaf has a tri-state port, so a plain module is instantiated.
        let plain = ir.add_module("plain");
        let px = ir.add_input(plain, "px", 0).unwrap();
        ir.add_output(plain, "py", 0, px).unwrap();
        ir.inst(top, plain, "u0", &[x]).unwrap();
        ir.fixed_cell(top, LibCellId::new(3), "", &[(0, x)], &[1], None)
            .unwrap();
        Fix { ir, leaf, top }
    }

    fn port(f: &Fix, name: &str, bit: u32) -> CutPoint {
        let id = (0..f.ir.str_count())
            .find(|&i| f.ir.str(BStrId::new(i)) == name)
            .unwrap();
        CutPoint::Port {
            name: BStrId::new(id),
            bit,
        }
    }

    fn seq(pin: SeqPin) -> CutPoint {
        CutPoint::Seq {
            seq: SeqId::new(0),
            pin,
        }
    }

    fn cell(c: u32, pin: u16) -> CutPoint {
        CutPoint::Cell {
            cell: CellId::new(c),
            pin,
        }
    }

    #[test]
    fn name_key_is_hierarchical() {
        let f = fix();
        let flat = name_key(&f.ir, f.leaf);
        assert_eq!(flat(&seq(SeqPin::Q)).as_deref(), Some("r[0]#Q"));
        assert_eq!(flat(&seq(SeqPin::D)).as_deref(), Some("r[0]#D"));
        assert_eq!(flat(&seq(SeqPin::Clk)).as_deref(), Some("r[0]#Clk"));
        // Inlined under an instance path, the keys carry the path joined with `/`.
        let deep = name_key_in(&f.ir, f.leaf, "u0/u1");
        assert_eq!(deep(&seq(SeqPin::Q)).as_deref(), Some("u0/u1/r[0]#Q"));
        assert_eq!(deep(&port(&f, "q", 0)).as_deref(), Some("u0/u1/q[0]"));
        assert_eq!(deep(&cell(0, 4)).as_deref(), Some("u0/u1/u_cg#4"));
        assert_eq!(deep(&cell(0, 6)).as_deref(), Some("u0/u1/u_cg#6"));
        assert_ne!(flat(&seq(SeqPin::Q)), deep(&seq(SeqPin::Q)));
    }

    #[test]
    fn name_key_roles_and_gaps() {
        let f = fix();
        let key = name_key(&f.ir, f.leaf);
        assert_eq!(key(&port(&f, "d", 0)).as_deref(), Some("d[0]"));
        // A fixed cell is keyed by the master pin, not by position.
        assert_eq!(key(&cell(0, 2)).as_deref(), Some("u_cg#2"));
        assert_eq!(key(&cell(0, 0)), None, "the cell has no master pin 0");
        // A tri-state node is named by its port.
        let tri = |tri: u32, pin| CutPoint::Tri {
            tri: TriId::new(tri),
            pin,
        };
        assert_eq!(key(&tri(0, TriPin::En)).as_deref(), Some("pad[3]#tri_en"));
        assert_eq!(
            key(&tri(0, TriPin::Data)).as_deref(),
            Some("pad[3]#tri_data")
        );
        assert_eq!(key(&tri(7, TriPin::En)), None);
        // Points of another module, or out of range, have no key.
        let top = name_key(&f.ir, f.top);
        assert_eq!(top(&seq(SeqPin::Q)), None);
        assert_eq!(top(&cell(0, 2)), None);
        let far = CutPoint::Seq {
            seq: SeqId::new(99),
            pin: SeqPin::Q,
        };
        assert_eq!(key(&far), None);
        // An instance is keyed by its name and pin position.
        let inst = |pin| CutPoint::Inst {
            inst: BInstId::new(0),
            pin,
        };
        assert_eq!(top(&inst(0)).as_deref(), Some("u0#0"));
        assert_eq!(key(&inst(0)), None);
        // A fixed cell without a name has no key.
        assert_eq!(top(&cell(1, 0)), None);
    }

    #[test]
    fn name_key_is_deterministic() {
        let f = fix();
        let copy = f.ir.clone();
        let (a, b) = (name_key(&f.ir, f.leaf), name_key(&copy, f.leaf));
        for pin in [SeqPin::Q, SeqPin::D, SeqPin::Clk, SeqPin::En, SeqPin::Test] {
            assert_eq!(a(&seq(pin)), b(&seq(pin)));
        }
    }
}
