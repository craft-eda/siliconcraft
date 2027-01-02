//! Structural Verilog: the loader into the database and the writer. The scanner, the model, the
//! reader and the construct table are the crate `craft-verilog`.

pub mod load;
pub mod models;
pub mod write;

// Crate-private aliases keep the `super::` and `crate::verilog::` paths of the loader and the
// writer valid.
#[cfg(test)]
pub(crate) use craft_verilog::{
    Assign, CONSTRUCTS, Conns, Decl, DeclKind, Expr, Netlist, Sel, read,
};
pub(crate) use craft_verilog::{constructs, model, scan};

pub use crate::codes::{
    VLG0101, VLG0102, VLG0103, VLG0104, VLG0105, VLG0106, VLG0107, VLG0108, VLG0109, VLG0110,
    VLG0111, VLG0112, VLG0113, VLG0114, VLG0115, VLG0116, VLG0117, VLG0118, VLG0119, VLG0120,
    VLG0121, VLG0201, VLG0202, VLG0203, VLG0204, VLG0205, VLG0206, VLG0207, VLG0208, VLG0209,
    VLG0210, VLG0211, VLG0212, VLG0213, VLG0214, VLG0215, VLG0216, VLG0217, VLG0218, VLG0219,
    VLG0220, VLG0221, VLG0222, VLG0223, VLG0224, VLG0225, VLG0226, VLG0227,
};
pub use load::{LoadSummary, Text, load, load_texts};
pub use models::{Selection, Written, used_cells, write_cells, write_masters, write_models};
pub use write::{WRITTEN, write, write_counted, written_name};
