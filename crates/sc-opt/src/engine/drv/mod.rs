//! The kernels of the design-rule repair of the published resizer \[@openroad-rsz-design-code\]
//! (`RepairDesign.cc`), on plain data: no timer, no database. A caller reads the net, calls the
//! kernel and turns the answer into an edit.
//!
//! - `wire`: the walk over the buffered net of a driver (`repairNet`: wire, junction and load
//!   nodes), with the repeaters it asks for.
//! - `region`: the fanout repair by bisection of the load box (`subdivideRegion`,
//!   `makeRegionRepeaters`).
//! - `size`: the resize of a driver by least violation (`repairDriverSlew`) and the cap limit a
//!   slew left after it implies (`findSlewLoadCap`).
//!
//! Each call works on one net and sizes its arrays by that net, so nets run in parallel.

pub mod region;
pub mod size;
pub mod wire;
