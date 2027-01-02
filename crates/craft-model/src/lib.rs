//! The equivalence model: the IR, the x rules, bit-blasting, the miter and the cover model.

pub mod blast;
pub mod cells;
pub mod clock_bits;
pub mod clock_gate;
pub mod codes;
pub mod content;
pub mod facts;
pub mod ir;
pub mod left_out;
pub mod miter;
pub mod name;
pub mod rules;
pub mod seq;
pub mod step;
pub mod verify;
pub mod wires;

pub use craft_model_aig as aig;
