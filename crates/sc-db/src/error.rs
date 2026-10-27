//! Database errors and their diagnostics.

use sc_api::diag::{Code, CodeInfo, Diagnostic, Location, ObjRef};
use sc_core::geom::Rect;
use sc_core::id::{DpRegionId, GroupId, InstId, IoPinId, ModuleId, PortId, RegionId};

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

/// Code `DB0301`: invalid extension definition.
pub const DB0301: Code = Code::error("DB0301");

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
    UnknownLayer(sc_core::id::LayerId),
    /// A shape value breaks a rule of its table.
    #[error("{0}")]
    BadShape(ShapeRule),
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

impl From<DbError> for Diagnostic {
    fn from(e: DbError) -> Self {
        let code = match e {
            DbError::Dead(_) => DB0001,
            DbError::OutOfRange(_) => DB0002,
            DbError::LengthMismatch { .. } => DB0003,
            DbError::NothingToUndo => DB0004,
            DbError::NothingToRedo => DB0005,
            DbError::StaleId { .. } => DB0006,
            DbError::WrongModule { .. } => DB0007,
            DbError::BitRange => DB0008,
            DbError::IoPinNotOnTop(_) | DbError::TopHasIoPins(_) => DB0009,
            DbError::UnknownLayer(_) => DB0010,
            DbError::BadShape(_) => DB0011,
            DbError::RegionInUse { .. } => DB0012,
            DbError::BadConstraint(_) => DB0014,
            DbError::DpRegionTagged { .. } => DB0015,
            DbError::SameDpRegion(_) => DB0018,
            DbError::DpRegionsInDifferentModules { .. } => DB0019,
            DbError::ExtensionTagOutOfRange { .. } => DB0020,
            DbError::LibsLoaded => DB0205,
            DbError::NoTop => DB0013,
        };
        let d = Diagnostic::new(code, e.to_string());
        match e {
            DbError::Dead(obj) | DbError::OutOfRange(obj) | DbError::WrongModule { obj, .. } => {
                d.at(Location::Object { obj, at: None })
            }
            DbError::RegionInUse { region, .. } => d.at(Location::Object {
                obj: ObjRef::Region(region),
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
                ConstraintRule::NotFinite { file, at } | ConstraintRule::BadSpan { file, at },
            ) => d.at(Location::Span {
                file,
                start: at.start,
                end: at.end,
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
        code: DB0301,
        summary: "invalid extension definition",
        explanation: "A crate registered an extension definition that breaks a rule of the section registry. The message names the rule: a name that is not lower-case segments joined by '.' (each segment is a lower-case letter followed by lower-case letters, digits and '_'; section names follow the same rule), a name that is already registered or is a core table prefix, a section that does not start with the extension name, sections that are unsorted or repeated, a section that a core table or another extension already owns, a string pool whose `.offsets` and `.bytes` sections do not come in pairs with the same prefix, or no sections at all. The registry is unchanged. This is a bug in the crate that defines the extension. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use sc_core::id::{DpRegionId, InstId};

    use super::*;
    use crate::checkpoint::error::CheckpointError;
    use crate::libset::LibSetError;

    #[test]
    fn io_pin_errors_name_their_object() {
        let at = |e: DbError| Diagnostic::from(e).locations;
        let port = sc_core::id::PortId::new(2);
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
        assert_eq!(tagged.severity(), sc_api::diag::Severity::Error);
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
            DbError::StaleId {
                expected: 1,
                got: 0,
            },
            DbError::WrongModule {
                obj: ObjRef::Net(sc_core::id::NetId::new(0)),
                module: sc_core::id::ModuleId::new(0),
            },
            DbError::BitRange,
            DbError::IoPinNotOnTop(sc_core::id::PortId::new(0)),
            DbError::UnknownLayer(sc_core::id::LayerId::new(0)),
            DbError::BadShape(ShapeRule::InvertedRect(Rect {
                lo: sc_core::geom::Point { x: 1, y: 0 },
                hi: sc_core::geom::Point { x: 0, y: 0 },
            })),
            DbError::RegionInUse {
                region: RegionId::new(0),
                group: GroupId::new(0),
            },
            DbError::LibsLoaded,
            DbError::NoTop,
            DbError::BadConstraint(ConstraintRule::TooMany),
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
            crate::dp_region::dissolved_note(&[], DpRegionId::new(0), "r"),
            crate::dp_region::merged_note(&[], DpRegionId::new(0), "r", DpRegionId::new(1), "s"),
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
        // DB0205 (`LibsLoaded`) is in the first list, so compare as sets.
        let mut want: Vec<Code> = CODES.iter().map(|c| c.code.clone()).collect();
        let key = |c: &Code| c.as_str().to_owned();
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want);
    }
}
