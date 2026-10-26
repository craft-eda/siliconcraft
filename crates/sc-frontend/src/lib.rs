//! The RTL frontend: `SystemVerilog` to the Word IR.
//!
//! This crate owns the `rtl` checkpoint extension, the slang exchange, the construct table
//! and the lowering to the Word IR. Its diagnostic codes use the prefix `RTL`, listed in
//! [`CODES`].
//!
//! - Exchange: [`exchange`] is the versioned canonical JSON that the slang worker writes,
//!   and the request bundle that it reads. [`slang::SlangExchange`] runs it through
//!   `sc-worker`.
//! - Lowering: [`lower`] turns the expressions and constants of the exchange into Word IR
//!   values; the module builder follows the same path.

pub mod codes;
pub mod constructs;
pub mod exchange;
pub(crate) mod fold;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod lower;
pub mod slang;

pub use codes::CODES;
pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, lookup};
