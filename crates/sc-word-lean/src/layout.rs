//! Where the state of the top module sits in the Lean structures: the names that a tool outside
//! the exporter needs to talk about `State` and `Inputs` (the invariant tools of `sc-word-inv`).

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, WModuleId, WordIr};

use crate::emit::{plan, state_names, str_of};

/// A port of the top module and its Lean field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortField {
    /// The port name in the Word IR.
    pub port: String,
    /// The field of `Inputs` or `Outputs`.
    pub field: String,
    /// The width in bits.
    pub width: u32,
}

/// One register of the flattened design: a `reg` op, or one row of a `memory` op. The list is in
/// the order in which a model of the design flattens its registers: the registers of a module
/// in op order, then the instances in op order, each one depth first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegLeaf {
    /// The instance names (as in the Word IR) from the top to the module of the register.
    pub instance: Vec<String>,
    /// The name of the op in the Word IR.
    pub name: String,
    /// The Lean access path from a `State` value of the top: the fields of the instances and
    /// then the field of the register, such as `inst_u0.q`.
    pub path: String,
    /// The bits of the row or register.
    pub width: u32,
    /// The index in the field of the first bit (non-zero for the rows of a memory: row `k` is
    /// the bits `k * width` upward).
    pub offset: u32,
    /// The op is a row of a `memory`.
    pub memory: bool,
}

/// The names of the Lean export of a design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The namespace of the top module.
    pub namespace: String,
    /// The namespaces of all modules, the top last.
    pub namespaces: Vec<String>,
    /// The fields of `Inputs` of the top.
    pub inputs: Vec<PortField>,
    /// The fields of `Outputs` of the top.
    pub outputs: Vec<PortField>,
    /// The registers of the flattened design.
    pub regs: Vec<RegLeaf>,
}

/// The layout of the export of `top`: the same names that [`crate::export`] writes.
///
/// # Errors
///
/// The structural errors of [`crate::export`] (`WLN0001`, `WLN0003` to `WLN0005`).
pub fn layout(ir: &WordIr, top: &str) -> Result<Layout, Vec<Diagnostic>> {
    let (top_id, order, names) = plan(ir, top, false)?;
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let (mut ni, mut no) = (names[&top_id].inputs.iter(), names[&top_id].outputs.iter());
    for op in ir.ops_of(top_id) {
        // Only a port names a string in its first attribute; other ops keep numbers there.
        let port = || str_of(ir, ir.op_attr(op)[0]).to_owned();
        match ir.op_kind(op) {
            OpKind::Input => {
                if let Some((field, width)) = ni.next() {
                    inputs.push(PortField {
                        port: port(),
                        field: field.clone(),
                        width: *width,
                    });
                }
            }
            OpKind::Output => {
                if let Some((field, width)) = no.next() {
                    outputs.push(PortField {
                        port: port(),
                        field: field.clone(),
                        width: *width,
                    });
                }
            }
            _ => {}
        }
    }
    let mut regs = Vec::new();
    walk(ir, top_id, &mut Vec::new(), &mut Vec::new(), &mut regs);
    Ok(Layout {
        namespace: names[&top_id].ns.clone(),
        namespaces: order.iter().map(|m| names[m].ns.clone()).collect(),
        inputs,
        outputs,
        regs,
    })
}

/// The registers of `m` in op order, then the instances in op order, depth first.
fn walk(
    ir: &WordIr,
    m: WModuleId,
    inst: &mut Vec<String>,
    lean: &mut Vec<String>,
    out: &mut Vec<RegLeaf>,
) {
    let ops = ir.ops_of(m);
    let fields = state_names(ir, &ops);
    let prefix = |lean: &[String], field: &str| {
        lean.iter()
            .map(String::as_str)
            .chain([field])
            .collect::<Vec<_>>()
            .join(".")
    };
    for (op, field) in &fields {
        let name = str_of(ir, ir.op_attr(*op)[1]).to_owned();
        match ir.op_kind(*op) {
            OpKind::Reg => out.push(RegLeaf {
                instance: inst.clone(),
                name,
                path: prefix(lean, field),
                width: ir.value_width(sc_word::ValueId::new(ir.op_results(*op).start)),
                offset: 0,
                memory: false,
            }),
            OpKind::Memory => {
                let (rows, w) = ir.memory_shape(*op).unwrap_or((0, 0));
                for k in 0..rows {
                    out.push(RegLeaf {
                        instance: inst.clone(),
                        name: name.clone(),
                        path: prefix(lean, field),
                        width: w,
                        offset: k * w,
                        memory: true,
                    });
                }
            }
            _ => {}
        }
    }
    for (op, field) in &fields {
        if ir.op_kind(*op) == OpKind::Inst {
            let callee = WModuleId::new(ir.op_attr(*op)[0]);
            inst.push(str_of(ir, ir.op_attr(*op)[1]).to_owned());
            lean.push(field.clone());
            walk(ir, callee, inst, lean, out);
            lean.pop();
            inst.pop();
        }
    }
}
