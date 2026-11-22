//! Design for test: the scan chain record (extension `scan`), its transaction hook and the scan
//! rule check. See the design page `design/frontend-and-synthesis/scan-insertion`.

pub mod codes;
pub mod functional;
mod hook;
pub mod insert;
pub mod record;
pub mod reorder;
pub mod rules;
pub mod shift;
pub mod stil;

pub use codes::CODES;
pub use insert::{
    ChainSummary, InsertOpts, InsertReport, Mix, TestSignal, existing_test_port, insert,
};
pub use record::{
    Chain, ChainCell, DomainKey, Edge, ModeValues, SCAN, ScanEnd, ScanRecord, TestPorts,
};
pub use rules::{Control, GateTally, RuleOpts, RuleReport, TestConstants, UnscannedClass, check};
