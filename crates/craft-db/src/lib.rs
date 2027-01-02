//! Design database: chunked copy-on-write columns, tables, transactions, snapshots and
//! the undo journal.

pub mod accounting;
pub mod block;
pub mod block_frame;
pub mod checkpoint;
pub mod column;
pub mod command_checkpoint;
pub mod compact;
pub mod constraints;
pub mod corners;
pub mod csr;
pub mod db;
pub mod design;
pub mod dont_touch;
pub mod dp_region;
pub use dp_region::{Addend, Addends, ArithKind, ArithRecord, Ext, Role};
#[cfg(test)]
mod dirty_insts_tests;
pub mod error;
pub mod ext;
pub mod flatten;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod hier;
pub mod hier_walk;
pub mod hierarchy;
pub mod join;
pub mod journal;
pub mod library;
pub mod libset;
pub mod names;
pub mod occurrence;
pub mod overlay;
pub mod parasitics;
pub mod pin_point;
pub mod pin_role;
pub mod route_tables;
pub mod row_fit;
pub mod scenarios;
pub mod spill;
pub mod tables;
mod tag;
#[cfg(test)]
mod test_ops;
pub mod tracks;
pub mod txn;
pub mod union_find;
pub mod uniquify;
pub mod view;

pub use column::{Cold, Column, ColumnError, unit, unit_parts};
pub use command_checkpoint::{CommandCheckpoint, CommandRollbackError, RollbackIdentity};
pub use compact::Remap;
pub use constraints::Constraints;
pub use corners::{Corner, match_cells};
pub use csr::Csr;
pub use db::HistoryState;
pub use db::{
    CHANGE_LOG_LEN, Change, Db, DbSourceIdentity, HighWater, Mark, Snapshot, SnapshotSource,
};
pub use design::{Design, Row, SegsByLayer};

/// The scope of an object at the level of its module: no scope.
pub const ROOT_SCOPE: craft_core::id::ScopeId = craft_core::id::ScopeId::ROOT;
pub use block_frame::{BlockFrame, BlockFrames, FramePin};
pub use craft_core::id::Epoch;
pub use error::{CODES, DbError, ShapeRule};
pub use ext::{
    Absorbed, CommitCx, DpRegionLookup, ExtReader, Extension, ExtensionDef, SectionRegistry,
};
pub use flatten::{
    Flattened, clear_blocks, flatten, flatten_with, merged_note, set_block, unflatten, unflatten_db,
};
pub use hierarchy::{HIER, HierRecord, ScopeView, TopScopes, blocks, common_scope};
pub use journal::{Dirty, Group, Op, Routes};
pub use libset::{LibSet, LibSetError, LoadedLib};
pub use names::{Names, NotScanned};
pub use overlay::{
    DesignPlacement, OverlayPin, OverlayPlace, OverlayRow, PLACE_LOG_LEN, PlacementOverlay,
    PlacementView,
};
pub use parasitics::{Parasitics, RcNet, RcNode};
pub use pin_role::{
    PinRole, PortDirs, Terminal, has_driver, is_supply_pin, pick_driver, pin_role, port_dirs,
    port_dirs_of,
};
pub use route_tables::{
    GcellGridTable, RouteKind, RouteRule, RouteShape, RouteStatus, Seg, SegForm, Via, ViaDef,
    ViaDefParams, ViaDefTable, ViaRef, ViaTable, seg_rect,
};
pub use scenarios::ScenarioDef;
pub use tables::{
    BlockageKind, BlockageTable, BusKind, BusTable, DpRegionTable, GroupTable, InstOrigin,
    InstTable, IoPinTable, MasterRef, ModuleTable, NetTable, PinTable, PlaceStatus, PortDir,
    PortTable, RegionKind, RegionRectTable, RegionTable, RowTable, ScopeInfo, ScopeTable, SegTable,
    TrackDir, TrackTable,
};
pub use txn::Txn;
pub use uniquify::{uniquify, uniquify_avoiding};
