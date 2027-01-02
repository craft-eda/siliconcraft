//! Database errors and their diagnostics.

use craft_api::diag::{Code, CodeInfo, Diagnostic, Location, ObjRef};
use craft_core::geom::Rect;
use craft_core::id::{DpRegionId, GroupId, InstId, IoPinId, ModuleId, NetId, PortId, RegionId};

use crate::checkpoint::error::{DB0101, DB0102, DB0103, DB0104, DB0105, DB0106, DB0107, DB0108};
use crate::constraints::ConstraintRule;

/// Code `DB0001`: object is deleted.
pub const DB0001: Code = Code::error("DB0001");
/// Code `DB0002`: object ID out of range.
pub const DB0002: Code = Code::error("DB0002");
/// Code `DB0003`: column length mismatch.
pub const DB0003: Code = Code::error("DB0003");
/// Code `DB0004`: nothing to undo.
pub const DB0004: Code = Code::error("DB0004");
/// Code `DB0005`: nothing to redo.
pub const DB0005: Code = Code::error("DB0005");
/// Code `DB0006`: stale ID.
pub const DB0006: Code = Code::error("DB0006");
/// Code `DB0007`: net or port in another module.
pub const DB0007: Code = Code::error("DB0007");
/// Code `DB0008`: bit index is `i32::MIN`.
pub const DB0008: Code = Code::error("DB0008");
/// Code `DB0009`: I/O pin and top module disagree.
pub const DB0009: Code = Code::error("DB0009");
/// Code `DB0010`: layer not in the library set.
pub const DB0010: Code = Code::error("DB0010");
/// Code `DB0011`: shape value not allowed.
pub const DB0011: Code = Code::error("DB0011");
/// Code `DB0012`: region still used by a group.
pub const DB0012: Code = Code::error("DB0012");
/// Code `DB0013`: the design has no top module.
pub const DB0013: Code = Code::error("DB0013");
/// Code `DB0014`: constraint not allowed.
pub const DB0014: Code = Code::error("DB0014");

/// Code `DB0015`: datapath region tag is already set.
pub const DB0015: Code = Code::error("DB0015");
/// Code `DB0016`: datapath region dissolved.
pub const DB0016: Code = Code::note("DB0016");
/// Code `DB0017`: datapath regions merged.
pub const DB0017: Code = Code::note("DB0017");
/// Code `DB0018`: datapath region merged into itself.
pub const DB0018: Code = Code::error("DB0018");
/// Code `DB0019`: datapath regions lie in different modules.
pub const DB0019: Code = Code::error("DB0019");
/// Code `DB0020`: extension tag outside the region table.
pub const DB0020: Code = Code::error("DB0020");

/// Code `DB0021`: edit inside a multiply instantiated block.
pub const DB0021: Code = Code::error("DB0021");
/// Code `DB0022`: module still in use.
pub const DB0022: Code = Code::error("DB0022");
/// Code `DB0023`: a module is an instance of itself.
pub const DB0023: Code = Code::error("DB0023");
// `DB0024` (a flat name is not unique or a name has a `/`) is retired and never reused: a name
// with a `/` is legal, and a real collision is `DB0047`.
/// Code `DB0025`: the design has no recorded hierarchy.
pub const DB0025: Code = Code::error("DB0025");
/// Code `DB0026`: a cell is on a net its scope does not name.
pub const DB0026: Code = Code::error("DB0026");
// `DB0027` (no module of that name) is retired and never reused: `design.block` names a
// definition, and `APP1446` is its unknown-name code.
/// Code `DB0028`: the hierarchy record does not encode.
pub const DB0028: Code = Code::error("DB0028");
/// Code `DB0029`: the hierarchy is larger than the row numbers allow.
pub const DB0029: Code = Code::error("DB0029");
/// Code `DB0030`: the hierarchy record or its walk broke an invariant.
pub const DB0030: Code = Code::error("DB0030");
/// Code `DB0031`: a cell is an instance of a module the design lacks.
pub const DB0031: Code = Code::error("DB0031");
/// Code `DB0032`: a boundary joins a net tied to 0 with a net tied to 1.
pub const DB0032: Code = Code::error("DB0032");
/// Code `DB0033`: top nets were merged into other nets.
pub const DB0033: Code = Code::note("DB0033");
/// Code `DB0034`: a port of the top module is on a net the top module does not name.
pub const DB0034: Code = Code::error("DB0034");
/// Code `DB0035`: routing value not allowed.
pub const DB0035: Code = Code::error("DB0035");
/// Code `DB0036`: via definition still used by a via.
pub const DB0036: Code = Code::error("DB0036");
/// Code `DB0037`: via not in the library set.
pub const DB0037: Code = Code::error("DB0037");
/// Code `DB0038`: a layer rule the router does not honour.
pub const DB0038: Code = Code::warning("DB0038");
/// Code `DB0039`: a net to delete still has a pin or a port.
pub const DB0039: Code = Code::error("DB0039");
/// Code `DB0040`: a net to delete still has a route segment or via.
pub const DB0040: Code = Code::error("DB0040");
/// Code `DB0041`: a property, size, cut or antenna rule of a layer that the router does not
/// honour.
pub const DB0041: Code = Code::warning("DB0041");

/// Code `DB0042`: an exception has a different number of `-through` lists and edges.
pub const DB0042: Code = Code::error("DB0042");

/// Code `DB0043`: an instance name is empty or has an empty level.
pub const DB0043: Code = Code::error("DB0043");

/// Code `DB0044`: a mark cannot be used: it is closed, of another database or from before a
/// step boundary.
pub const DB0044: Code = Code::error("DB0044");

/// Code `DB0045`: the journal does not hold what a mark was opened on.
pub const DB0045: Code = Code::error("DB0045");
/// Code `DB0046`: the hierarchy record has a dissolved scope, which has no border to write.
pub const DB0046: Code = Code::error("DB0046");
/// Code `DB0047`: flatten would give two objects of the hierarchy one flat name, or a flat name
/// that reads as a path into a scope that does not hold the object.
pub const DB0047: Code = Code::error("DB0047");

/// Code `DB0201`: cell defined in two libraries.
pub const DB0201: Code = Code::error("DB0201");
/// Code `DB0202`: libraries differ in database units.
pub const DB0202: Code = Code::error("DB0202");
/// Code `DB0203`: libraries differ in layers or sites.
pub const DB0203: Code = Code::error("DB0203");
/// Code `DB0204`: no library given.
pub const DB0204: Code = Code::error("DB0204");
/// Code `DB0205`: library set already loaded.
pub const DB0205: Code = Code::error("DB0205");
/// Code `DB0206`: library file cannot be read.
pub const DB0206: Code = Code::error("DB0206");
/// Code `DB0207`: corner name repeated.
pub const DB0207: Code = Code::error("DB0207");
/// Code `DB0208`: a cell has other pins in a corner.
pub const DB0208: Code = Code::error("DB0208");
/// Code `DB0209`: a cell has other timing arcs in a corner.
pub const DB0209: Code = Code::error("DB0209");
/// Code `DB0210`: cells of the first corner that another corner lacks.
pub const DB0210: Code = Code::note("DB0210");
/// Code `DB0211`: a corner has another database unit, layers or sites.
pub const DB0211: Code = Code::error("DB0211");
/// Code `DB0212`: a corner was added before the library set.
pub const DB0212: Code = Code::error("DB0212");

/// Code `DB0213`: a constraint file was given an empty mode name.
pub const DB0213: Code = Code::error("DB0213");
/// Code `DB0214`: a constraint file was read without a mode after modes exist.
pub const DB0214: Code = Code::note("DB0214");

/// Code `DB0215`: a scenario names a corner the design lacks.
pub const DB0215: Code = Code::error("DB0215");
/// Code `DB0216`: a scenario names a mode the constraints lack.
pub const DB0216: Code = Code::error("DB0216");
/// Code `DB0217`: scenario name repeated.
pub const DB0217: Code = Code::error("DB0217");
/// Code `DB0218`: a scenario has an empty name.
pub const DB0218: Code = Code::error("DB0218");
/// Code `DB0219`: a scenario covers no check.
pub const DB0219: Code = Code::error("DB0219");
/// Code `DB0220`: a constraint file would remove the mode of a declared scenario.
pub const DB0220: Code = Code::error("DB0220");
/// Code `DB0221`: an RC network names an RC corner that no corner has.
pub const DB0221: Code = Code::error("DB0221");
/// Code `DB0222`: an RC network breaks a rule.
pub const DB0222: Code = Code::error("DB0222");
/// Code `DB0223`: an RC network has coupling capacitors, which are not stored yet.
pub const DB0223: Code = Code::error("DB0223");
/// Code `DB0224`: a net is listed twice in one set of RC networks.
pub const DB0224: Code = Code::error("DB0224");

/// Code `DB0225`: a module is instantiated more than once where one instance is needed.
pub const DB0225: Code = Code::error("DB0225");
/// Code `DB0226`: a constant net lies in a scope.
pub const DB0226: Code = Code::error("DB0226");
/// Code `DB0227`: a scope is not valid for the call.
pub const DB0227: Code = Code::error("DB0227");
/// Code `DB0228`: a name or a scope added to a module would read as a path through a scope.
pub const DB0228: Code = Code::error("DB0228");
/// Code `DB0229`: an edit of a block copy changes a port of the block.
pub const DB0229: Code = Code::error("DB0229");
/// Code `DB0230`: the design changed in the rows of a block after its copy was taken.
pub const DB0230: Code = Code::error("DB0230");
/// Code `DB0231`: an edit of a block copy cannot be written back.
pub const DB0231: Code = Code::error("DB0231");
/// Code `DB0232`: a module below a block definition is also used outside the block.
pub const DB0232: Code = Code::error("DB0232");
/// Code `DB0233`: replacing the constraints would leave a scenario without its mode.
pub const DB0233: Code = Code::error("DB0233");

/// Code `DB0301`: invalid extension definition.
pub const DB0301: Code = Code::error("DB0301");

fn modes_list(known: &[String]) -> String {
    if known.is_empty() {
        "none".to_owned()
    } else {
        known.join(", ")
    }
}

/// Why a database call failed. A failing call has no effect.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    /// The object was deleted.
    #[error("{0} is deleted")]
    Dead(ObjRef),
    /// The object ID is past the end of its table.
    #[error("{0} is out of range")]
    OutOfRange(ObjRef),
    /// A bulk column has the wrong number of rows.
    #[error("column has {got} rows, expected {expected}")]
    LengthMismatch {
        /// The row count the table has.
        expected: u32,
        /// The row count given.
        got: u32,
    },
    /// The undo history is empty.
    #[error("nothing to undo")]
    NothingToUndo,
    /// The redo history is empty.
    #[error("nothing to redo")]
    NothingToRedo,
    /// A mark is closed, belongs to another database or predates a step boundary, a command
    /// recovery, a compaction or a checkpoint load.
    #[error("the mark is not open on this database")]
    StaleMark,
    /// The journal no longer holds the groups a mark was opened on (a group was taken back
    /// below the mark, or the group after it is not the one it was opened before).
    #[error("the journal does not hold the groups of the mark")]
    MarkMismatch,
    /// The record lists scopes and no ports, pins or nets (the scopes of an inlined body), so
    /// there is no boundary to write a module for.
    #[error(
        "scope `{path}` of the hierarchy record ({scopes} scopes) is dissolved: a body that was inlined has no module boundary to write"
    )]
    ScopeDissolved {
        /// The path of the first dissolved scope.
        path: String,
        /// The number of scopes of the record.
        scopes: usize,
    },
    /// A generation tag does not match the current one.
    #[error("stale ID: generation {got}, expected {expected}")]
    StaleId {
        /// The current generation.
        expected: u32,
        /// The generation on the ID.
        got: u32,
    },
    /// An object belongs to another module than the one it was used with.
    #[error("{obj} is not in {module}")]
    WrongModule {
        /// The object.
        obj: ObjRef,
        /// The module it was expected in.
        module: ModuleId,
    },
    /// The bit index `i32::MIN` stands for "no bit" and cannot name a bit.
    #[error("bit index {} is reserved for \"no bit\"", i32::MIN)]
    BitRange,
    /// An I/O pin was asked for on a port that is not a port of the top module.
    #[error("{0} is not a port of the top module")]
    IoPinNotOnTop(PortId),
    /// A new top module would leave an I/O pin on a port of another module.
    #[error("{0} sits on a port of another module")]
    TopHasIoPins(IoPinId),
    /// A layer is not in the library set.
    #[error("{0} is not a layer of the library set")]
    UnknownLayer(craft_core::id::LayerId),
    /// A shape value breaks a rule of its table.
    #[error("{0}")]
    BadShape(ShapeRule),
    /// A routing value breaks a rule of its table.
    #[error("{0}")]
    BadRoute(crate::route_tables::RouteRule),
    /// A via definition cannot be deleted while a live via uses it.
    #[error("{def} is still used by {via}")]
    ViaDefInUse {
        /// The via definition.
        def: craft_core::id::ViaDefId,
        /// A live via that uses it.
        via: craft_core::id::ViaId,
    },
    /// A library via index is not a via of the library set.
    #[error("library via {0} is not a via of the library set")]
    UnknownLibVia(u32),
    /// A region cannot be deleted while a live group is bound to it.
    #[error("{region} is still used by {group}")]
    RegionInUse {
        /// The region.
        region: RegionId,
        /// A live group bound to the region.
        group: GroupId,
    },
    /// A library set is loaded already. A design takes one.
    #[error("a library set is already loaded")]
    LibsLoaded,
    /// Another corner has this name already.
    #[error("corner {0} is declared twice")]
    DuplicateCorner(String),
    /// A corner was added to a design without a library set (corner 0).
    #[error("corner {0} needs the library set of the first corner: load it first")]
    NoFirstCorner(String),
    /// A corner differs from corner 0 in a way that rejects it: `DB0208`, `DB0209` or `DB0211`.
    #[error("{message}")]
    CornerDiff {
        /// The code of the first difference.
        code: Code,
        /// The message of the first difference.
        message: String,
    },
    /// A scenario names a corner that the design does not have.
    #[error("scenario {scenario} names the corner {corner}, which the design does not have")]
    UnknownScenarioCorner {
        /// The scenario.
        scenario: String,
        /// The corner it names.
        corner: String,
    },
    /// A scenario names a mode that the constraints do not have.
    #[error("scenario {scenario} names the mode {mode}, which the constraints do not have (modes: {})", modes_list(.known))]
    UnknownScenarioMode {
        /// The scenario.
        scenario: String,
        /// The mode it names.
        mode: String,
        /// The modes the constraints have.
        known: Vec<String>,
    },
    /// Two scenarios have the same name.
    #[error("scenario {0} is declared twice")]
    DuplicateScenario(String),
    /// A scenario has an empty name.
    #[error("a scenario has an empty name")]
    EmptyScenarioName,
    /// A scenario covers neither setup nor hold.
    #[error("scenario {0} covers no check: give setup, hold or both")]
    ScenarioWithoutChecks(String),
    /// Parasitics name an RC corner that no corner of the design has.
    #[error("the RC corner {rc_corner} is not the RC corner of any corner of the design (RC corners: {})", modes_list(.known))]
    UnknownRcCorner {
        /// The RC corner given.
        rc_corner: String,
        /// The RC corners of the design.
        known: Vec<String>,
    },
    /// An RC network breaks a rule.
    #[error("the RC network of net {net} is not valid: {rule}")]
    BadRcNet {
        /// The net.
        net: craft_core::id::NetId,
        /// The rule that failed.
        rule: String,
    },
    /// An RC network has coupling capacitors.
    #[error("the RC network of net {net} has coupling capacitors, which are not stored")]
    CouplingNotStored {
        /// The net.
        net: craft_core::id::NetId,
    },
    /// A constant net (`<const0>` or `<const1>`) was asked for in a scope.
    #[error("the constant net `{name}` must lie at the level of its module, not in a scope")]
    ConstNotRoot {
        /// The name of the net.
        name: String,
    },
    /// A scope row or a scope call that breaks a rule of the scope table.
    #[error("{0}")]
    BadScope(String),
    /// A name or a scope added to a module reads as a path through a scope of the module, or a
    /// scope has a path that a name or the name of another scope reads through.
    #[error("{0}")]
    ScopeReadsThrough(String),
    /// An edit of a block copy changes the ports of the block or the pins on them.
    #[error("{0}")]
    BlockPort(String),
    /// The rows of a block changed in the design after its copy was taken.
    #[error("{0}")]
    BlockStale(String),
    /// An edit of a block copy cannot be applied to the design.
    #[error("{0}")]
    BlockEdit(String),
    /// A module below a block definition is also instantiated outside the block.
    #[error("{0}")]
    BlockShared(String),
    /// A net is listed twice in one set of RC networks.
    #[error("the net {net} is listed twice in the RC networks")]
    RcNetTwice {
        /// The net.
        net: craft_core::id::NetId,
    },
    /// Adding a constraint file would leave a declared scenario without its mode.
    #[error(
        "scenario {scenario} is in the mode {mode}, which the constraint file {file} (mode {new_mode}) would remove"
    )]
    ScenarioLosesMode {
        /// The scenario.
        scenario: String,
        /// The mode it is in.
        mode: String,
        /// The file that was to be added.
        file: String,
        /// The mode of that file.
        new_mode: String,
    },
    /// Replacing the constraints would leave a declared scenario without its mode.
    #[error(
        "scenario {scenario} is in the mode {mode}, which the replacing constraint file {file} (mode {new_mode}) lacks"
    )]
    ReplaceLosesMode {
        /// The scenario.
        scenario: String,
        /// The mode it is in.
        mode: String,
        /// The file that replaces the constraints.
        file: String,
        /// The mode of that file.
        new_mode: String,
    },
    /// The design has no top module.
    #[error("the design has no top module")]
    NoTop,
    /// A constraint command breaks a rule.
    #[error("{0}")]
    BadConstraint(ConstraintRule),
    /// An instance has a datapath region tag already. Only a dissolve or a merge of the
    /// region changes it.
    #[error("{inst} already has the datapath region {dp_region}")]
    DpRegionTagged {
        /// The instance.
        inst: InstId,
        /// The region it has.
        dp_region: DpRegionId,
    },
    /// A datapath region cannot be merged into itself.
    #[error("{0} cannot be merged into itself")]
    SameDpRegion(DpRegionId),
    /// Two datapath regions have rows in different modules at one level, so they cannot be
    /// merged. A region belongs to one module.
    #[error(
        "{from} cannot be merged into {into}: their rows in the {level} lie in different modules"
    )]
    DpRegionsInDifferentModules {
        /// The level that spans two modules: `netlist`, or the name of an extension such as
        /// `word` or `bit`.
        level: &'static str,
        /// The region that would absorb the other.
        into: DpRegionId,
        /// The region that would be absorbed.
        from: DpRegionId,
    },
    /// An extension value has a datapath region tag outside the region table.
    #[error(
        "extension \"{name}\" tags datapath regions below {end}, but the region table has {len} rows"
    )]
    ExtensionTagOutOfRange {
        /// The extension.
        name: &'static str,
        /// One past the largest tag the value has.
        end: u32,
        /// The number of rows of the region table.
        len: u32,
    },
    /// A logical edit inside a module of a block that has more than one occurrence. Every
    /// occurrence is the same module, so one occurrence alone cannot change.
    #[error(
        "module `{module}` belongs to the multiply instantiated block `{def}`; it has more than one occurrence, so one occurrence cannot be edited"
    )]
    MibEdit {
        /// The module that holds the object.
        module: String,
        /// The definition that is marked.
        def: String,
    },
    /// Modules cannot be deleted: one is the top module, or an instance outside them still
    /// has one as master.
    #[error("module {module} cannot be deleted: {why}")]
    ModuleInUse {
        /// The module.
        module: ModuleId,
        /// The reason, in words.
        why: String,
    },
    /// A module is, directly or through other modules, an instance of itself.
    #[error("instance `{inst}` is an instance of module `{module}`, which contains it")]
    HierCycle {
        /// The flat name of the instance.
        inst: String,
        /// The module.
        module: String,
    },
    /// Two objects of the hierarchy would get one flat name, or a flat name would read as a
    /// path into an instance that does not hold the object.
    #[error("{0}")]
    NameCollision(String),
    /// An instance name is empty or has an empty level (`a//b`, `a/`, `/a`).
    #[error("{0}")]
    EmptyInstanceName(String),
    /// The design has no recorded hierarchy to build from.
    #[error("the design has no recorded hierarchy; run design.flatten first")]
    NoHierRecord,
    /// A cell is on a net that its scope does not name, so the hierarchy has no way to write
    /// the connection.
    #[error("cell `{cell}` is on net `{net}`, which scope `{scope}` does not name")]
    ScopeNetUnnamed {
        /// The flat name of the cell.
        cell: String,
        /// The flat name of the net.
        net: String,
        /// The path of the scope, empty for the top module.
        scope: String,
    },
    /// A port of the top module is on a net of a block that the top module does not name.
    #[error(
        "port `{port}` of the top module is on net `{net}`, which the top module does not name"
    )]
    TopPortNetUnnamed {
        /// The port.
        port: String,
        /// The flat name of the net.
        net: String,
    },
    /// The hierarchy record does not encode.
    #[error("the hierarchy record does not encode: {0}")]
    HierEncode(String),
    /// The hierarchy has more nets or instances than the row numbers count.
    #[error("the hierarchy has more than 2^32 {0}")]
    HierTooBig(&'static str),
    /// The record or the walk broke an invariant that the code checks for.
    #[error("hierarchy invariant broken: {0}")]
    HierInvariant(String),
    /// A cell is an instance of a module that the design lacks.
    #[error("cell `{cell}` is an instance of module `{module}`, which the design lacks")]
    MissingModule {
        /// The flat name of the cell.
        cell: String,
        /// The module name.
        module: String,
    },
    /// A module boundary joins a net tied to 0 with a net tied to 1.
    #[error("net `{zero}` is tied to 0 and net `{one}` to 1, and a module boundary joins them")]
    ConstantConflict {
        /// The flat name of the net tied to 0.
        zero: String,
        /// The flat name of the net tied to 1.
        one: String,
    },
    /// A net cannot be deleted while a live pin or port is on it.
    #[error("net `{net_name}` is still connected to {on}")]
    NetInUse {
        /// The net.
        net: NetId,
        /// The flat name of the net, with its bit.
        net_name: String,
        /// A live pin or port on it.
        obj: ObjRef,
        /// The kind and the flat name of `obj`, with its bit: "pin `u/A`" or "port `x[3]`".
        on: String,
    },
    /// A net cannot be deleted while a live route segment or via is on it.
    #[error("{net} still has the routing {obj}")]
    NetRouted {
        /// The net.
        net: NetId,
        /// A live segment or via on it.
        obj: ObjRef,
    },
}

/// The rule a shape value broke. The message names the rule.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum ShapeRule {
    /// A rectangle has its lower-left corner above or right of its upper-right corner.
    #[error("rectangle ({}, {}) to ({}, {}) is not normalised", .0.lo.x, .0.lo.y, .0.hi.x, .0.hi.y)]
    InvertedRect(Rect),
    /// A blockage density is NaN or infinite.
    #[error("blockage density is not a finite number")]
    DensityNotFinite,
    /// A blockage density is below 0 or above 100 percent.
    #[error("blockage density is outside 0 to 100 percent")]
    DensityRange,
    /// A blockage of a kind without density has a density.
    #[error("blockage density is set for a kind that has no density")]
    DensityNotPartial,
    /// A routing blockage has no layer.
    #[error("routing blockage has no layer")]
    RoutingNeedsLayer,
    /// A placement blockage has a layer.
    #[error("placement blockage has a layer")]
    PlacementHasLayer,
    /// A layer is the value the tables use for "no layer".
    #[error("layer is the reserved value for no layer")]
    ReservedLayer,
    /// A route segment is neither horizontal nor vertical.
    #[error("route segment is not horizontal or vertical")]
    DiagonalSeg,
    /// A route segment is narrower than 1 DBU.
    #[error("route segment width is below 1")]
    WidthBelowOne,
}

impl DbError {
    /// The diagnostic code of the error.
    #[allow(clippy::too_many_lines, reason = "one arm per error")]
    fn code(&self) -> Code {
        match *self {
            DbError::Dead(_) => DB0001,
            DbError::OutOfRange(_) => DB0002,
            DbError::LengthMismatch { .. } => DB0003,
            DbError::NothingToUndo => DB0004,
            DbError::NothingToRedo => DB0005,
            DbError::StaleMark => DB0044,
            DbError::MarkMismatch => DB0045,
            DbError::ScopeDissolved { .. } => DB0046,
            DbError::StaleId { .. } => DB0006,
            DbError::WrongModule { .. } => DB0007,
            DbError::BitRange => DB0008,
            DbError::IoPinNotOnTop(_) | DbError::TopHasIoPins(_) => DB0009,
            DbError::UnknownLayer(_) => DB0010,
            DbError::BadShape(_) => DB0011,
            DbError::BadRoute(_) => DB0035,
            DbError::ViaDefInUse { .. } => DB0036,
            DbError::UnknownLibVia(_) => DB0037,
            DbError::RegionInUse { .. } => DB0012,
            DbError::BadConstraint(ConstraintRule::ThroughEdges { .. }) => DB0042,
            DbError::BadConstraint(ConstraintRule::EmptyMode { .. }) => DB0213,
            DbError::BadConstraint(_) => DB0014,
            DbError::DpRegionTagged { .. } => DB0015,
            DbError::SameDpRegion(_) => DB0018,
            DbError::DpRegionsInDifferentModules { .. } => DB0019,
            DbError::ExtensionTagOutOfRange { .. } => DB0020,
            DbError::LibsLoaded => DB0205,
            DbError::DuplicateCorner(_) => DB0207,
            DbError::NoFirstCorner(_) => DB0212,
            DbError::UnknownScenarioCorner { .. } => DB0215,
            DbError::UnknownScenarioMode { .. } => DB0216,
            DbError::DuplicateScenario(_) => DB0217,
            DbError::EmptyScenarioName => DB0218,
            DbError::ScenarioWithoutChecks(_) => DB0219,
            DbError::ScenarioLosesMode { .. } => DB0220,
            DbError::UnknownRcCorner { .. } => DB0221,
            DbError::BadRcNet { .. } => DB0222,
            DbError::CouplingNotStored { .. } => DB0223,
            DbError::RcNetTwice { .. } => DB0224,
            DbError::ConstNotRoot { .. } => DB0226,
            DbError::BadScope(_) => DB0227,
            DbError::ScopeReadsThrough(_) => DB0228,
            DbError::BlockPort(_) => DB0229,
            DbError::BlockStale(_) => DB0230,
            DbError::BlockEdit(_) => DB0231,
            DbError::BlockShared(_) => DB0232,
            DbError::ReplaceLosesMode { .. } => DB0233,
            DbError::CornerDiff { ref code, .. } => code.clone(),
            DbError::NoTop => DB0013,
            DbError::MibEdit { .. } => DB0021,
            DbError::ModuleInUse { .. } => DB0022,
            DbError::HierCycle { .. } => DB0023,
            DbError::NameCollision(_) => DB0047,
            DbError::EmptyInstanceName(_) => DB0043,
            DbError::NoHierRecord => DB0025,
            DbError::ScopeNetUnnamed { .. } => DB0026,
            DbError::TopPortNetUnnamed { .. } => DB0034,
            DbError::HierEncode(_) => DB0028,
            DbError::HierTooBig(_) => DB0029,
            DbError::HierInvariant(_) => DB0030,
            DbError::MissingModule { .. } => DB0031,
            DbError::ConstantConflict { .. } => DB0032,
            DbError::NetInUse { .. } => DB0039,
            DbError::NetRouted { .. } => DB0040,
        }
    }
}

impl From<DbError> for Diagnostic {
    fn from(e: DbError) -> Self {
        let d = Diagnostic::new(e.code(), e.to_string());
        match e {
            DbError::Dead(obj) | DbError::OutOfRange(obj) | DbError::WrongModule { obj, .. } => {
                d.at(Location::Object { obj, at: None })
            }
            DbError::NetInUse { net, .. } | DbError::NetRouted { net, .. } => {
                d.at(Location::Object {
                    obj: ObjRef::Net(net),
                    at: None,
                })
            }
            DbError::RegionInUse { region, .. } => d.at(Location::Object {
                obj: ObjRef::Region(region),
                at: None,
            }),
            DbError::ViaDefInUse { def, .. } => d.at(Location::Object {
                obj: ObjRef::ViaDef(def),
                at: None,
            }),
            DbError::DpRegionTagged { inst, .. } => d.at(Location::Object {
                obj: ObjRef::Inst(inst),
                at: None,
            }),
            DbError::SameDpRegion(r) => d.at(Location::Object {
                obj: ObjRef::DpRegion(r),
                at: None,
            }),
            DbError::DpRegionsInDifferentModules { from, .. } => d.at(Location::Object {
                obj: ObjRef::DpRegion(from),
                at: None,
            }),
            DbError::IoPinNotOnTop(port) => d.at(Location::Object {
                obj: ObjRef::Port(port),
                at: None,
            }),
            DbError::TopHasIoPins(pin) => d.at(Location::Object {
                obj: ObjRef::IoPin(pin),
                at: None,
            }),
            DbError::BadConstraint(
                ConstraintRule::NotFinite { file, at }
                | ConstraintRule::BadSpan { file, at }
                | ConstraintRule::ThroughEdges { file, at, .. },
            ) => d.at(Location::Span {
                file,
                start: at.start.into(),
                end: at.end.into(),
            }),
            _ => d,
        }
    }
}

/// The codes of database and checkpoint errors.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DB0001,
        summary: "object is deleted",
        explanation: "A database call named an object that was deleted. The call had no effect. Use an object that is alive. Severity: error.",
    },
    CodeInfo {
        code: DB0002,
        summary: "object ID out of range",
        explanation: "A database call named an object whose ID is past the end of its table. The call had no effect. Use an ID the table has. Severity: error.",
    },
    CodeInfo {
        code: DB0003,
        summary: "column length mismatch",
        explanation: "A bulk column has a different number of rows than the table. The call had no effect. Give one value per row. Severity: error.",
    },
    CodeInfo {
        code: DB0004,
        summary: "nothing to undo",
        explanation: "An undo was asked for, and the undo history is empty. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0005,
        summary: "nothing to redo",
        explanation: "A redo was asked for, and the redo history is empty. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0006,
        summary: "stale ID",
        explanation: "An ID carries a generation that is not the current one, because the table was compacted or changed since. The call had no effect. Look the object up again. Severity: error.",
    },
    CodeInfo {
        code: DB0007,
        summary: "net or port in another module",
        explanation: "A database call joined two objects that belong to different modules, such as a port and a net. The call had no effect. Use a net of the module that owns the port. Severity: error.",
    },
    CodeInfo {
        code: DB0008,
        summary: "bit index is reserved",
        explanation: "A database call gave the bit index -2147483648 (the smallest 32-bit integer). The database uses that value for \"no bit\", so it cannot name a bit. The call had no effect. Use another index. Severity: error.",
    },
    CodeInfo {
        code: DB0009,
        summary: "I/O pin and top module disagree",
        explanation: "An I/O pin was asked for on a port that is not a port of the top module, or a new top module would leave I/O pins on the ports of another module. The call had no effect. Use a port of the top module, or delete the I/O pins first. Severity: error.",
    },
    CodeInfo {
        code: DB0010,
        summary: "layer not in the library set",
        explanation: "A database call named a layer that the loaded library set does not have. The call had no effect. Use a layer of the library set. With no library set loaded, every layer is accepted. Severity: error.",
    },
    CodeInfo {
        code: DB0011,
        summary: "shape value not allowed",
        explanation: "A database call gave a shape value that breaks a rule. The message names the rule: a rectangle whose lower-left corner is above or to the right of its upper-right corner, a blockage density that is not a number from 0 to 100 or is set for a kind without density, a routing blockage without a layer, a placement blockage with a layer, a route segment that is not horizontal or vertical, a layer that is the reserved no-layer value, or a route segment narrower than 1. The call had no effect. Change the value to follow the rule. Severity: error.",
    },
    CodeInfo {
        code: DB0012,
        summary: "region still used by a group",
        explanation: "A database call deleted a region while a live group is bound to it. The call had no effect. Delete the groups first, or bind them to another region. Severity: error.",
    },
    CodeInfo {
        code: DB0013,
        summary: "design has no top module",
        explanation: "A command needs the top module of the netlist, and the design has none. The call had no effect. Read a netlist that names a top module, or set one. Severity: error.",
    },
    CodeInfo {
        code: DB0014,
        summary: "constraint not allowed",
        explanation: "A constraint command given to the database breaks a rule. The message names the rule: a number that is NaN or infinite, such as a clock period or a delay; a source span that ends before it starts; or more constraint files or commands than a 32-bit index can count. The call had no effect. Constraint values are finite numbers in the units of the constraint file. Severity: error.",
    },
    CodeInfo {
        code: DB0015,
        summary: "datapath region tag is already set",
        explanation: "A database call changed or cleared the datapath region of an instance that already has one. The tag stays on the instance until its region is dissolved or merged. The call had no effect. Dissolve or merge the region instead. Severity: error.",
    },
    CodeInfo {
        code: DB0016,
        summary: "datapath region dissolved",
        explanation: "A datapath region was dissolved: the instances made from it lost their tag and the region is dead. The message names the region and every level that changed (the netlist, the word level, the bit level). Later steps no longer see these cells as one datapath. Severity: note.",
    },
    CodeInfo {
        code: DB0017,
        summary: "datapath regions merged",
        explanation: "Two datapath regions were merged: the instances of the second now carry the first and the second is dead. The message names both regions and every level that changed (the netlist, the word level, the bit level). Severity: note.",
    },
    CodeInfo {
        code: DB0018,
        summary: "datapath region merged into itself",
        explanation: "A database call merged a datapath region into itself. The call had no effect. Give two different regions. Severity: error.",
    },
    CodeInfo {
        code: DB0019,
        summary: "datapath regions lie in different modules",
        explanation: "A database call merged two datapath regions whose tagged rows lie in different modules at one level: the netlist, the Word IR or the Bit IR. The message names the level. A datapath region belongs to one module at every level, so the merge is refused and the call had no effect. Merge regions of one module, or leave them apart. Severity: error.",
    },
    CodeInfo {
        code: DB0020,
        summary: "extension tag outside the region table",
        explanation: "A database call set an extension value, such as a Word IR or a Bit IR, that has a datapath region tag at or past the number of rows of the region table. A checkpoint of it could not be read back, so the value is refused and the call had no effect. Add the region first, or give the value tags of regions that exist. Severity: error.",
    },
    CodeInfo {
        code: DB0021,
        summary: "edit inside a multiply instantiated block",
        explanation: "A database call added, deleted or reconnected an object inside a module that a block module with more than one occurrence reaches. Every occurrence is the same module, so one occurrence cannot change alone. The message names the module and the definition of the block. The call had no effect. Run the stage `uniquify` of `synthesize` first, which gives each occurrence a module of its own, or change the definition for all occurrences. Severity: error.",
    },
    CodeInfo {
        code: DB0022,
        summary: "module still in use",
        explanation: "A database call deleted modules, but one is the top module or an instance outside the deleted modules still has it as its master. The message names the module and the reason. The call had no effect. Delete the instances first. Severity: error.",
    },
    CodeInfo {
        code: DB0023,
        summary: "a module is an instance of itself",
        explanation: "Flatten reached an instance whose module is already on the path from the top, so the hierarchy has no finite flat form. The message names the instance and the module. The call had no effect. Break the cycle in the netlist. Severity: error.",
    },
    CodeInfo {
        code: DB0025,
        summary: "the design has no recorded hierarchy",
        explanation: "A step needs the instance tree that `design.flatten` records, and the design has none. The call had no effect. Run `design.flatten` first. Severity: error.",
    },
    CodeInfo {
        code: DB0026,
        summary: "a cell is on a net its scope does not name",
        explanation: "Writing the hierarchy back needs each cell to be on a net that the scope of the cell names: a net of the same level, or a net that one of its ports reaches. A cell is on a net of another level that no port of its level carries, for example a net added to the top module after the flatten and connected to a cell inside a block. The message names the cell, the net and the scope. The call had no effect. Connect the cell to a net of its own level, or add a port. Severity: error.",
    },
    CodeInfo {
        code: DB0028,
        summary: "the hierarchy record does not encode",
        explanation: "Encoding the recorded hierarchy for a checkpoint or a size check failed in the encoder. The message gives the encoder error. This does not happen for the types the record uses. The call had no effect. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: DB0029,
        summary: "the hierarchy is larger than the row numbers allow",
        explanation: "The expanded hierarchy has more nets, or more instances, than a 32-bit row number counts. The message names the kind. The call had no effect. Keep the largest blocks with `design.block` so that they are not expanded. Severity: error.",
    },
    CodeInfo {
        code: DB0030,
        summary: "hierarchy invariant broken",
        explanation: "The recorded hierarchy fails its own checks (a row names a string or an instance that is not there), or flatten found a net class without a flat net. The message says which. The call had no effect. This is a bug or a damaged record: report it with the design. Severity: error.",
    },
    CodeInfo {
        code: DB0031,
        summary: "a cell is an instance of a module the design lacks",
        explanation: "A cell of the flat design has a module as its master, and the design has no live module of that name, so the hierarchy cannot be built. The message names the cell and the module. The call had no effect. Keep the module in the design. Severity: error.",
    },
    CodeInfo {
        code: DB0032,
        summary: "a boundary joins a net tied to 0 with a net tied to 1",
        explanation: "Flatten joins the nets on the two sides of a module boundary, and one side is tied to 0 and the other to 1, so the joined net would have two values. The message names both nets. The call had no effect. Fix the connection in the netlist. Severity: error.",
    },
    CodeInfo {
        code: DB0033,
        summary: "top nets were merged into other nets",
        explanation: "A module boundary joined two nets of the top module (a feedthrough), so flatten kept one and moved every pin and port to it. The other net stays in the design with no pin. The message lists the nets that were left. Severity: note.",
    },
    CodeInfo {
        code: DB0034,
        summary: "a port of the top module is on a net the top module does not name",
        explanation: "Writing the hierarchy back needs each port of the top module to be on a net of the top module. A port was moved onto a net of a block, for example `m1/t`, which no port of the block carries to the top module. The message names the port and the net. The call had no effect. Put the port on a net of the top module. Severity: error.",
    },
    CodeInfo {
        code: DB0035,
        summary: "routing value not allowed",
        explanation: "A database call gave a routing value that breaks a rule of the route tables. The message names the rule: a route rectangle or virtual connection with a width, an extension that is negative or on a shape that is not a path, a route rectangle that is not normalised, a via definition without cuts or rectangles, a via definition name that a live definition has, regular wiring with a special wiring shape, or a gcell grid pattern with a count or step below 1. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0036,
        summary: "via definition still used by a via",
        explanation: "A via definition of the design cannot be deleted while a live via instance uses it. The message names the definition and one via. The call had no effect. Delete the vias first. Severity: error.",
    },
    CodeInfo {
        code: DB0037,
        summary: "via not in the library set",
        explanation: "A via instance names a library via by an index that the vias of the loaded library set do not reach, or names one with no library set loaded. The call had no effect. Use a via of the library set, or a via definition of the design. Severity: error.",
    },
    CodeInfo {
        code: DB0038,
        summary: "layer rule the router does not honour",
        explanation: "A layer of the technology LEF has a stored rule that the rule checker of the routing design does not cover: `MAXWIDTH`, the density rules (`MAXIMUMDENSITY`, `MINIMUMDENSITY`, `DENSITYCHECKWINDOW`, `DENSITYCHECKSTEP`), the spacing clauses `SAMENET`, `NOTCHLENGTH`, `ENDOFNOTCHWIDTH`, `LENGTHTHRESHOLD` and `RANGE` with `INFLUENCE`, and the spacing tables `TWOWIDTHS`, `INFLUENCE` and `ORTHOGONAL`. `sc_db::library::unhonoured_rule_warnings` returns one warning for each layer and rule. The message names the layer and the rule. Severity: warning.",
    },
    CodeInfo {
        code: DB0039,
        summary: "net to delete still has a pin or port",
        explanation: "`Txn::delete_nets` deletes nets that nothing is on any more. A live pin of a live instance, or a live port, is still on one of them. The message names the net and one pin or port. The call had no effect. Move or delete the pins and ports first. Severity: error.",
    },
    CodeInfo {
        code: DB0040,
        summary: "net to delete still has routing",
        explanation: "A net goes with `Txn::delete_nets`, or with its module in `Txn::delete_modules` and `flatten`. A live route segment or via is still on one of the nets to delete, and a checkpoint with routing on a deleted net cannot be read. The message names the net and one segment or via. The call had no effect. Delete the routing of the net first. Severity: error.",
    },
    CodeInfo {
        code: DB0041,
        summary: "layer property rule the router does not honour",
        explanation: "A layer of the technology LEF has a stored rule from a `LEF58_*` property (end of line spacing, end of line keep-out, corner spacing, width table, pitch, right way on grid, rectangles only, cut class spacing table, cut class enclosure, `SAMEMASK` of a cut class table), a `MASK` count of a layer that is no routing layer, a `MINSIZE` or `MINIMUMCUT` statement or an antenna statement, and the router does not use it yet. `sc_db::library::unhonoured_rule_warnings` returns one warning for each layer and rule, after the `DB0038` warnings of the layer. The message names the layer and the rule. Severity: warning.",
    },
    CodeInfo {
        code: DB0043,
        summary: "an instance name is empty or has an empty level",
        explanation: "Flatten reached an instance whose name is empty or has an empty level (`a//b`, `a/`, `/a`), so the name is not a path of instance names. The message names the instance and its module. The call had no effect. Rename the instance in the netlist. Severity: error.",
    },
    CodeInfo {
        code: DB0044,
        summary: "mark is not open on this database",
        explanation: "`Db::back_to` or `Db::release_mark` was given a mark that is closed already, was opened on another database, or was opened before a step boundary, a command recovery, a compaction or a checkpoint load, which end every open mark. The call had no effect. Open a new mark. Severity: error.",
    },
    CodeInfo {
        code: DB0045,
        summary: "journal does not hold the groups of the mark",
        explanation: "`Db::back_to` was given an open mark whose groups the journal no longer holds: more groups were taken back than were committed since the mark, or the group after the mark is not the one that was committed after it. The call had no effect. This is a bug of the caller. Severity: error.",
    },
    CodeInfo {
        code: DB0046,
        summary: "hierarchy record has a dissolved scope",
        explanation: "`unflatten`, and so `io.write_verilog` with `hierarchy = recorded`, was given a design whose `hier` record has a scope in the state dissolved, which lists no port, pin or net. Flat synthesis inlines the hierarchy before the netlist is made and the stage `map` records only the scopes, so that cells keep their place for the macro placer and the views; the instance boundaries are gone, the scopes are dissolved and no module can be written for them. The message names the first dissolved scope. The call had no effect. Write the netlist with `hierarchy = stored`, or make a module a block with `design.block` before the synthesis to keep its boundary. Severity: error.",
    },
    CodeInfo {
        code: DB0047,
        summary: "flat names collide",
        explanation: "Flatten names each object by the path of instance names joined with `/` and its local name, and a name may itself hold a `/` (an escaped identifier of a netlist). Two objects of the hierarchy would get one flat name, or the flat name of an object would read as a path into a scope that does not hold it: the instance `a` holding `b/c` beside an instance `a/b` gives a cell `a/b/c` that reads as the cell `c` of `a/b`. Instances, cells and nets are checked; the message names both objects, or the object and the scope it reads into. The call had no effect. Rename one of them in the netlist. Severity: error.",
    },
    CodeInfo {
        code: DB0042,
        summary: "through points and through edges differ in number",
        explanation: "A timing exception given to the database has a different number of `-through` lists and `-through` edges (`through` and `through_rf`). Each list needs one edge selection, so a list would be left without an edge or an edge without a list. The message gives the two numbers. The call had no effect. Give one edge for each list. Severity: error.",
    },
    CodeInfo {
        code: DB0101,
        summary: "cannot access checkpoint",
        explanation: "An operating-system call on a checkpoint file failed. The message names the path and the system error. Check that the file exists and can be read or written. Severity: error.",
    },
    CodeInfo {
        code: DB0102,
        summary: "not a checkpoint",
        explanation: "The file is not a checkpoint: it is shorter than the checkpoint header or does not start with the checkpoint magic bytes. Check the path. Severity: error.",
    },
    CodeInfo {
        code: DB0103,
        summary: "checkpoint has an older schema version",
        explanation: "The checkpoint was written with an older schema version than this tool reads. Run `db.migrate` on it to write a current copy. Severity: error.",
    },
    CodeInfo {
        code: DB0104,
        summary: "checkpoint has a newer schema version",
        explanation: "The checkpoint was written with a newer schema version than this tool reads. Use a newer tool. Severity: error.",
    },
    CodeInfo {
        code: DB0105,
        summary: "checkpoint chunk is corrupt",
        explanation: "The hash of a checkpoint chunk or of the manifest does not match its bytes. The file is damaged. Restore it from a copy or write it again. Severity: error.",
    },
    CodeInfo {
        code: DB0106,
        summary: "malformed checkpoint",
        explanation: "The bytes of a checkpoint do not follow the format. The message says what is wrong. The file is damaged or was not written by this tool. Severity: error.",
    },
    CodeInfo {
        code: DB0107,
        summary: "checkpoint library missing or changed",
        explanation: "A checkpoint records the path and the body digest of each library file of its library set, and reopens the files when it loads. A file is missing, cannot be read, or has another digest. The message gives the path and both digests as blake3:<hex>. Paths are stored as given, so a relative path is read from the current directory: resume from the directory the run started in, or restore the library file. Severity: error.",
    },
    CodeInfo {
        code: DB0108,
        summary: "checkpoint section has no registered owner",
        explanation: "The checkpoint holds a section that is neither a core section nor a section of an extension this build registers, for example a section written by a build with more extensions. The message names the section. Read the file with the build that wrote it. Severity: error.",
    },
    CodeInfo {
        code: DB0201,
        summary: "cell defined in two libraries",
        explanation: "Two libraries of one library set define a cell of the same name. The message names the cell and both files. Remove one of the libraries, or build them without the duplicate. Severity: error.",
    },
    CodeInfo {
        code: DB0202,
        summary: "libraries differ in database units",
        explanation: "A library of a library set has another number of database units per micron than the first library. The message names the file and both values. Build all libraries of a set from the same technology. Severity: error.",
    },
    CodeInfo {
        code: DB0203,
        summary: "libraries differ in layers or sites",
        explanation: "A library of a library set has other layers or sites than the first library, or the set has more cells than a cell ID can number. Layer and site IDs must mean the same in every library of a set. Build all libraries of a set from the same technology LEF. Severity: error.",
    },
    CodeInfo {
        code: DB0204,
        summary: "no library given",
        explanation: "A library set was asked for without any library file. Give at least one file. Severity: error.",
    },
    CodeInfo {
        code: DB0205,
        summary: "library set already loaded",
        explanation: "A library set was loaded into a design that already has one. A design takes one library set. The call had no effect. Undo the first load, or start from a design without a library set. Severity: error.",
    },
    CodeInfo {
        code: DB0206,
        summary: "library file cannot be read",
        explanation: "An operating-system call on a library file failed. The message names the path and the system error. Check that the file exists and can be read. Severity: error.",
    },
    CodeInfo {
        code: DB0207,
        summary: "corner name repeated",
        explanation: "Two corners of one design have the same name. The first corner is the one `lib.load` names, and each entry of `corners` adds another. Corner names are unique, because a scenario names its corner. The message names the corner. Severity: error.",
    },
    CodeInfo {
        code: DB0208,
        summary: "cell has other pins in a corner",
        explanation: "A cell that two corners share has other pins in the library of a later corner than in the first corner: another name, direction or use, or another number of pins. The cells of all corners must agree, because a cell ID means the same cell in every corner. The message names the cell and the corner. Fix the library of that corner. Severity: error.",
    },
    CodeInfo {
        code: DB0209,
        summary: "cell has other timing arcs in a corner",
        explanation: "A cell that two corners share has a timing arc in one corner that the other lacks. Arcs are compared by from pin, to pin, timing type and sense; table values do not count. The message names the cell, the arc and the corner. Fix the library of that corner. Severity: error.",
    },
    CodeInfo {
        code: DB0210,
        summary: "corner lacks cells of the first corner",
        explanation: "The library of a later corner has no cell for some cells of the first corner. Cells are matched by name. A cell that one corner lacks is not usable in any corner, and an instance of it is an error. The message names the corner and lists the cells. Severity: note.",
    },
    CodeInfo {
        code: DB0211,
        summary: "corner has another database unit, layers or sites",
        explanation: "The libraries of a later corner have another database unit per micron, other layers or other sites than the first corner. Layer and site IDs must mean the same in every corner. Only the resistance and the capacitance of the layers can differ, and only when the libraries of both corners have a model of the wires (`rc_model`). Build the libraries of all corners from the same technology LEF. The message names the corner. Severity: error.",
    },
    CodeInfo {
        code: DB0212,
        summary: "corner added before the library set",
        explanation: "A corner was added to a design that has no library set. The first corner is the library set of `lib.load`, so load it first. The message names the corner. Severity: error.",
    },
    CodeInfo {
        code: DB0213,
        summary: "constraint file with an empty mode name",
        explanation: "A constraint file was added with a mode name that is empty. Name the mode, or leave it out to use `default`. The message names the file. Severity: error.",
    },
    CodeInfo {
        code: DB0214,
        summary: "constraint file read without a mode after modes exist",
        explanation: "A constraint file was read without a mode while the design already has files in other modes. The file goes to the mode `default`. Give the mode to put it elsewhere. The message names the file. Severity: note.",
    },
    CodeInfo {
        code: DB0215,
        summary: "scenario names an unknown corner",
        explanation: "A scenario names a corner that the design does not have. The corners are the first one of `lib.load` and each entry of its `corners`. The message names the scenario and the corner. Severity: error.",
    },
    CodeInfo {
        code: DB0216,
        summary: "scenario names an unknown mode",
        explanation: "A scenario names a mode that no constraint file of the design is in. Without constraint files the only mode is `default`. The message names the scenario, the mode and the modes the design has. Severity: error.",
    },
    CodeInfo {
        code: DB0217,
        summary: "scenario name repeated",
        explanation: "Two scenarios of one declaration have the same name. Scenario names are unique, because a report names its scenario. The message names the scenario. Severity: error.",
    },
    CodeInfo {
        code: DB0218,
        summary: "scenario with an empty name",
        explanation: "A scenario was declared with an empty name. Name every scenario. Severity: error.",
    },
    CodeInfo {
        code: DB0219,
        summary: "scenario covers no check",
        explanation: "A scenario was declared with neither the setup nor the hold check. Give it at least one. The message names the scenario. Severity: error.",
    },
    CodeInfo {
        code: DB0220,
        summary: "constraint file would remove the mode of a scenario",
        explanation: "A constraint file was added in a mode while a declared scenario is in the mode `default`, which exists only as long as the design has no constraint file. After the file, the mode of the scenario would not exist, and the checkpoint could not be read back. Add the constraint files first, then declare the scenarios, or declare the scenario in the mode of the file. The message names the scenario, its mode, the file and the mode of the file. Severity: error.",
    },
    CodeInfo {
        code: DB0221,
        summary: "RC corner not in the design",
        explanation: "Parasitics were stored for an RC corner that no corner of the design names. The RC corner of a corner is the `rc` given to `add_corner`, which is the corner name when none was given. The call had no effect. The message names the RC corner and the ones the design has. Severity: error.",
    },
    CodeInfo {
        code: DB0222,
        summary: "RC network not valid",
        explanation: "The RC network given for a net breaks a rule. The message names the net and the rule: the net is not live, the network has no node, a node is on a pin that is not a live pin of the net or on a layer the library set lacks, a resistor names a node that is not there or joins a node to itself, the ground capacitances are not one per node, or a resistance or capacitance is not a finite number of at least 0. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0223,
        summary: "RC network has coupling capacitors",
        explanation: "An RC network given for a net has coupling capacitors. The database stores the coupling folded into the ground capacitances, so the list of coupling capacitors must be empty. The message names the net. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0224,
        summary: "net listed twice in the RC networks",
        explanation: "One set of RC networks gives two networks for the same net. List each net once. The message names the net. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0225,
        summary: "module instantiated more than once",
        explanation: "A step reads the design as one tree in which every module has one instance, so a net or a cell has one hierarchical name. A module has more than one instance, or an instance of it lies inside it, so its objects have more than one name. The step stops and changes nothing, except the DFT rule check, which reports it as a violation of its report and goes on. The message names the module, the number of its instances beyond the first and one of them. Run `design.flatten` to expand the modules, or the stage `uniquify` of `synthesize` to copy each shared module, and run the step again. Severity: error.",
    },
    CodeInfo {
        code: DB0226,
        summary: "constant net in a scope",
        explanation: "A call asked for a constant net, `<const0>` or `<const1>`, in a scope. A constant net is one net of its module, so it lies at the level of the module itself and has no scope. The message names the net. The call had no effect. Pass the root scope for it. Severity: error.",
    },
    CodeInfo {
        code: DB0227,
        summary: "scope not valid for the call",
        explanation: "A call named a scope that is not a row of the scope table, or a scope that is not in the tree of the module of the object (every module has its own tree of scopes), or gave a scope a parent that is not the root or a scope of the same module, or a scope name that is empty or has an empty level. The message says which. The call had no effect. Severity: error.",
    },
    CodeInfo {
        code: DB0228,
        summary: "name reads through a scope",
        explanation: "An edit added a cell, a net or a scope to a module, and its flat name would read as a path through a scope of the module that does not hold it: a local name `a/q` at the root beside a scope `a`, a scope `a` added after such a name, or a scope whose name has several levels (`a/b`, the name of an instance with a `/`) beside a scope `a`, in either order. The database names an object by its scope and its local name, so two such objects would have one flat name. The message names the name and the scope. The call had no effect. Rename the object. Severity: error.",
    },
    CodeInfo {
        code: DB0229,
        summary: "edit of a block copy changes a port",
        explanation: "The write-back of an edited block copy (`sc_db::block`) found that the edit changes the interface of the block: a port of a module of the block was added, removed or changed (name, bit, direction or order), a port is on another net (but for a tie: an output port that was on a constant net may move to a new net of its module that only a new tie cell of that value drives) or its net is gone, an output port net does not have the same number of drivers inside the block as before, or an input port net has a driver inside the block. The instances of the block connect to the ports by name, so the block keeps its ports; cells inside the block, buffers on a port net included, may change. The message names the module and the port or net. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: DB0230,
        summary: "rows of a block changed after its copy",
        explanation: "The write-back of an edited block copy (`sc_db::block`) found that a row of a module of the block (an instance with its pins, a net, a port or a datapath region it uses) is not what it was when the copy was taken: the design was edited in the block after the copy. The write-back would overwrite that edit, so it stops. The message names the table and the row. The design is unchanged. Take a new copy and edit it again. Severity: error.",
    },
    CodeInfo {
        code: DB0231,
        summary: "edit of a block copy cannot be written back",
        explanation: "The write-back of an edited block copy (`sc_db::block`) cannot apply a change the edit made: a row outside the modules of the block was changed, a module or a scope was made, an instance or a net was renamed, the pins or the kind of an existing instance or datapath region changed, a datapath region or a group names an object outside the block, or a value other than the hierarchy record changed in an extension. The message says which. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: DB0232,
        summary: "module below a block is used outside the block",
        explanation: "A copy of a block definition (`sc_db::block`) was asked for, and a module below the definition is also instantiated by a module that is not part of the block. The write-back would change that other use too. The message names the module and the instance outside. The copy is not made. Give the block a copy of that module (the stage `uniquify` of `synthesize`). Severity: error.",
    },
    CodeInfo {
        code: DB0233,
        summary: "replacing the constraints loses the mode of a scenario",
        explanation: "The whole constraint set of a design was to be replaced by one file (`Txn::set_constraints`, used for the copy of a block), and a declared scenario is in another mode than the new file. The scenario would be left without its mode. The message names the scenario, its mode and the new file. Take the scenarios of other modes away first. Severity: error.",
    },
    CodeInfo {
        code: DB0301,
        summary: "invalid extension definition",
        explanation: "A crate registered an extension definition that breaks a rule of the section registry. The message names the rule: a name that is not lower-case segments joined by '.' (each segment is a lower-case letter followed by lower-case letters, digits and '_'; section names follow the same rule), a name that is already registered or is a core table prefix, a section that does not start with the extension name, sections that are unsorted or repeated, a section that a core table or another extension already owns, a string pool whose `.offsets` and `.bytes` sections do not come in pairs with the same prefix, or no sections at all. The registry is unchanged. This is a bug in the crate that defines the extension. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use craft_core::id::{DpRegionId, InstId};

    use super::*;
    use crate::checkpoint::error::CheckpointError;
    use crate::libset::LibSetError;

    #[test]
    fn io_pin_errors_name_their_object() {
        let at = |e: DbError| Diagnostic::from(e).locations;
        let port = craft_core::id::PortId::new(2);
        let pin = IoPinId::new(1);
        assert_eq!(
            at(DbError::IoPinNotOnTop(port)),
            vec![Location::Object {
                obj: ObjRef::Port(port),
                at: None
            }]
        );
        assert_eq!(
            at(DbError::TopHasIoPins(pin)),
            vec![Location::Object {
                obj: ObjRef::IoPin(pin),
                at: None
            }]
        );
    }

    #[test]
    fn dp_region_codes() {
        let d = |e: DbError| Diagnostic::from(e);
        let tagged = d(DbError::DpRegionTagged {
            inst: InstId::new(2),
            dp_region: DpRegionId::new(1),
        });
        assert_eq!(tagged.code(), DB0015);
        assert_eq!(tagged.severity(), craft_api::diag::Severity::Error);
        assert!(tagged.message.contains("dp_region#1"), "{}", tagged.message);
        let same = d(DbError::SameDpRegion(DpRegionId::new(4)));
        assert_eq!(same.code(), DB0018);
        assert_eq!(
            same.locations,
            vec![Location::Object {
                obj: ObjRef::DpRegion(DpRegionId::new(4)),
                at: None
            }]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "a table of every error")]
    fn db_codes_match_errors() {
        let obj = ObjRef::Inst(InstId::new(0));
        let db = [
            DbError::Dead(obj),
            DbError::OutOfRange(obj),
            DbError::LengthMismatch {
                expected: 1,
                got: 2,
            },
            DbError::NothingToUndo,
            DbError::NothingToRedo,
            DbError::StaleMark,
            DbError::MarkMismatch,
            DbError::ScopeDissolved {
                path: "u1".to_owned(),
                scopes: 2,
            },
            DbError::StaleId {
                expected: 1,
                got: 0,
            },
            DbError::WrongModule {
                obj: ObjRef::Net(craft_core::id::NetId::new(0)),
                module: craft_core::id::ModuleId::new(0),
            },
            DbError::BitRange,
            DbError::IoPinNotOnTop(craft_core::id::PortId::new(0)),
            DbError::UnknownLayer(craft_core::id::LayerId::new(0)),
            DbError::BadShape(ShapeRule::InvertedRect(Rect {
                lo: craft_core::geom::Point { x: 1, y: 0 },
                hi: craft_core::geom::Point { x: 0, y: 0 },
            })),
            DbError::BadRoute(crate::route_tables::RouteRule::Extension),
            DbError::ViaDefInUse {
                def: craft_core::id::ViaDefId::new(0),
                via: craft_core::id::ViaId::new(0),
            },
            DbError::UnknownLibVia(3),
            DbError::NetInUse {
                net: NetId::new(0),
                net_name: "n".into(),
                obj: ObjRef::Pin(craft_core::id::PinId::new(0)),
                on: "pin `u/A`".into(),
            },
            DbError::NetRouted {
                net: NetId::new(0),
                obj: ObjRef::Seg(craft_core::id::SegId::new(0)),
            },
            DbError::RegionInUse {
                region: RegionId::new(0),
                group: GroupId::new(0),
            },
            DbError::LibsLoaded,
            DbError::DuplicateCorner("c".into()),
            DbError::NoFirstCorner("c".into()),
            DbError::CornerDiff {
                code: DB0208,
                message: "m".into(),
            },
            DbError::CornerDiff {
                code: DB0209,
                message: "m".into(),
            },
            DbError::CornerDiff {
                code: DB0211,
                message: "m".into(),
            },
            DbError::NoTop,
            DbError::MibEdit {
                module: "m".into(),
                def: "d".into(),
            },
            DbError::ModuleInUse {
                module: ModuleId::new(0),
                why: "w".into(),
            },
            DbError::HierCycle {
                inst: "i".into(),
                module: "m".into(),
            },
            DbError::NameCollision("n".into()),
            DbError::EmptyInstanceName("n".into()),
            DbError::NoHierRecord,
            DbError::ScopeNetUnnamed {
                cell: "c".into(),
                net: "n".into(),
                scope: "s".into(),
            },
            DbError::TopPortNetUnnamed {
                port: "p".into(),
                net: "n".into(),
            },
            DbError::HierEncode("e".into()),
            DbError::HierTooBig("nets"),
            DbError::HierInvariant("i".into()),
            DbError::MissingModule {
                cell: "c".into(),
                module: "m".into(),
            },
            DbError::ConstantConflict {
                zero: "z".into(),
                one: "o".into(),
            },
            DbError::UnknownScenarioCorner {
                scenario: "s".into(),
                corner: "c".into(),
            },
            DbError::UnknownScenarioMode {
                scenario: "s".into(),
                mode: "m".into(),
                known: vec![],
            },
            DbError::DuplicateScenario("s".into()),
            DbError::EmptyScenarioName,
            DbError::ScenarioWithoutChecks("s".into()),
            DbError::UnknownRcCorner {
                rc_corner: "r".into(),
                known: vec![],
            },
            DbError::BadRcNet {
                net: craft_core::id::NetId::new(0),
                rule: "r".into(),
            },
            DbError::CouplingNotStored {
                net: craft_core::id::NetId::new(0),
            },
            DbError::RcNetTwice {
                net: craft_core::id::NetId::new(0),
            },
            DbError::ConstNotRoot { name: "n".into() },
            DbError::BadScope("s".into()),
            DbError::ScopeReadsThrough("s".into()),
            DbError::BlockPort("s".into()),
            DbError::BlockStale("s".into()),
            DbError::BlockEdit("s".into()),
            DbError::BlockShared("s".into()),
            DbError::ReplaceLosesMode {
                scenario: "s".into(),
                mode: "m".into(),
                file: "f".into(),
                new_mode: "n".into(),
            },
            DbError::ScenarioLosesMode {
                scenario: "s".into(),
                mode: "m".into(),
                file: "f".into(),
                new_mode: "n".into(),
            },
            DbError::BadConstraint(ConstraintRule::TooMany),
            DbError::BadConstraint(ConstraintRule::EmptyMode { file: "f".into() }),
            DbError::BadConstraint(ConstraintRule::ThroughEdges {
                file: "f".into(),
                at: crate::constraints::SrcSpan { start: 0, end: 1 },
                through: 2,
                edges: 1,
            }),
            DbError::DpRegionTagged {
                inst: InstId::new(0),
                dp_region: DpRegionId::new(0),
            },
            DbError::SameDpRegion(DpRegionId::new(0)),
            DbError::DpRegionsInDifferentModules {
                level: "netlist",
                into: DpRegionId::new(0),
                from: DpRegionId::new(1),
            },
            DbError::ExtensionTagOutOfRange {
                name: "x",
                end: 6,
                len: 0,
            },
        ];
        let notes = [
            Diagnostic::new(DB0210, "corner ff lacks 1 cell of corner tt: X"),
            Diagnostic::new(
                DB0214,
                "constraint file a.sdc has no mode, so it is in default",
            ),
            crate::dp_region::dissolved_note(&[], DpRegionId::new(0), "r"),
            crate::flatten::merged_note(&["a".to_owned()]),
            crate::dp_region::merged_note(&[], DpRegionId::new(0), "r", DpRegionId::new(1), "s"),
            Diagnostic::new(
                DB0038,
                "layer met1: the router does not honour the rule MAXWIDTH",
            ),
            Diagnostic::new(
                DB0041,
                "layer M2: the router does not honour the rule LEF58_RECTONLY",
            ),
        ];
        let bad_def = crate::ext::ExtensionDef {
            name: "Bad",
            about: "",
            sections: &[],
            load: |_| {
                Err(CheckpointError::Malformed {
                    what: "unused".into(),
                })
            },
        };
        let reg = [crate::ext::SectionRegistry::core()
            .register(Box::leak(Box::new(bad_def)))
            .unwrap_err()];
        let p = || "x.sccp".to_string();
        let cp = [
            CheckpointError::Io {
                path: p(),
                kind: std::io::ErrorKind::NotFound,
                message: "m".into(),
            },
            CheckpointError::NotACheckpoint { path: p() },
            CheckpointError::OldSchema {
                path: p(),
                found: 1,
                current: 2,
            },
            CheckpointError::NewerSchema {
                path: p(),
                found: 3,
                current: 2,
            },
            CheckpointError::Corrupt {
                section: "manifest".into(),
                chunk: 0,
            },
            CheckpointError::Malformed { what: "w".into() },
            CheckpointError::Library {
                path: p(),
                expected: [1; 32],
                found: None,
            },
            CheckpointError::UnknownSection {
                section: "x.a".into(),
            },
        ];
        let lib = [
            LibSetError::DuplicateCell {
                name: "c".into(),
                first: p(),
                second: p(),
            },
            LibSetError::Dbu {
                path: p(),
                found: 2,
                expected: 1,
            },
            LibSetError::Lists {
                path: p(),
                what: "w".into(),
            },
            LibSetError::Empty,
            LibSetError::Read {
                path: p(),
                kind: std::io::ErrorKind::NotFound,
                message: "m".into(),
            },
        ];
        let mut got: Vec<Code> = db
            .into_iter()
            .map(|e| Diagnostic::from(e).code().clone())
            .collect();
        got.extend(notes.into_iter().map(|d| d.code().clone()));
        got.extend(cp.into_iter().map(|e| Diagnostic::from(e).code().clone()));
        got.extend(lib.into_iter().map(|e| Diagnostic::from(e).code().clone()));
        got.extend(reg.into_iter().map(|d| d.code().clone()));
        // The one code of a module used twice is raised by the hierarchy walk, not by a `DbError`.
        got.push(
            crate::hier::SharedModule {
                inst: "u".into(),
                module: "m".into(),
                count: 1,
            }
            .diagnostic()
            .code()
            .clone(),
        );
        // DB0205 (`LibsLoaded`) is in the first list, so compare as sets.
        let mut want: Vec<Code> = CODES.iter().map(|c| c.code.clone()).collect();
        let key = |c: &Code| c.as_str().to_owned();
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want);
    }
}
