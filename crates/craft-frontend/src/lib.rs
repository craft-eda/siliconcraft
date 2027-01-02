//! The RTL frontend: `SystemVerilog` to the Word IR.
//!
//! This crate owns the `rtl` checkpoint extension, the slang exchange, the construct table
//! and the lowering to the Word IR. Its diagnostic codes use the prefix `RTL`, listed in
//! [`CODES`].
//!
//! - Exchange: [`exchange`] is the versioned canonical JSON that the slang worker writes,
//!   and the request bundle that it reads. [`slang::SlangExchange`] runs it through
//!   `craft-worker`.
//! - Lowering: [`lower`] turns a checked exchange into a Word IR. [`lower::lower`] classifies
//!   the construct records first and fails with all errors before it builds anything. Then it
//!   makes one Word module per exchange module, callees first, with the input and output
//!   ports (an unpacked array or struct port is split into one port per element or field),
//!   the continuous assignments, the procedures and the instances. Modules that differ in parameters get
//!   names `<def>`, `<def>__1`, and so on. An instance of a module that the RTL does not
//!   define calls a library module, named after the cell of the loaded library set. The
//!   drivers of every bit are planned first: bits with two drivers are `RTL0202`, bits that
//!   nothing drives read as the default of IEEE 1800-2023 Table 6-7 (`RTL0203`), and
//!   assignments in a loop with no logic are `RTL0217`. The expressions and constants are
//!   lowered by `lower::expr`. A procedure is lowered by symbolic execution of its statements
//!   (`lower::stmt`, `lower::state`): `if` and `case` merge, loops unroll up to
//!   `frontend.unroll_limit` ([`knobs::FrontendKnobs`]), calls inline, and each written range
//!   becomes logic, a latch or a register (`lower::proc`). An unpacked array or struct has no
//!   memory node: it is one packed leaf per element or field, a computed index is a `mux`
//!   tree for a read and one select per element for a write, and an array above
//!   `frontend.array_warn_bits` is `RTL0212` (`lower::array`). A conditional with a z arm is a
//!   tri-state driver, `word.tristate` (`lower::tristate`).
//! - Two languages: [`link`] makes one Word IR of the halves of a design in `SystemVerilog` and
//!   VHDL, each from the reader of its language.
//! - Shared by the readers: [`pads`] has the nets that go through pads of a library cell, and
//!   [`tri_merge`] the merge of several tri-state drivers of one net.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod cells;
pub mod codes;
pub mod constructs;
pub mod elab_bundle;
pub mod exchange;
pub(crate) mod fold;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod ghdl;
pub mod knobs;
pub mod link;
pub mod lower;
pub mod mixed;
pub mod pads;
pub mod rtl;
pub mod sandbox;
pub mod slang;
pub mod tri_merge;
pub mod vhdl;
pub mod vhdl_constructs;

pub use codes::CODES;
pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, lookup};
pub use craft_slang::SlangKnobs;
pub use knobs::{FrontendKnobs, SvReader};
pub use vhdl::VhdlKnobs;
pub use vhdl_constructs::{VHDL_CONSTRUCTS, VHDL_INVENTORY, VHDL_VERSIONS, lookup_vhdl};

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
#[cfg(test)]
pub(crate) fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}
