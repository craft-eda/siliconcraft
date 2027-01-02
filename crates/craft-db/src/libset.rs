//! Library sets: the compiled libraries a design uses, for one corner.

use std::collections::HashMap;
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use craft_core::geom::Dbu;
use craft_core::id::{LayerId, LibCellId, SiteId};

use crate::error::{DB0201, DB0202, DB0203, DB0204, DB0206};
use crate::library::{Layer, Library, LibraryError, Master, Site};

/// One compiled library of a [`LibSet`], with the path it was read from and its identity.
#[derive(Debug, Clone)]
pub struct LoadedLib {
    /// The path as it was given. It is never made absolute.
    pub path: String,
    /// The body digest of the file: the identity of the library.
    pub digest: [u8; 32],
    /// The library.
    pub library: Arc<Library>,
}

/// The libraries a design uses for one corner.
///
/// `LibCellId` numbering: the masters of `libs[0]`, then those of `libs[1]`, and so on,
/// each library in its own name order. Layers and sites come from `libs[0]`; every other
/// library has equal lists, so a [`LayerId`] and a [`SiteId`] are valid across the set.
/// `Master::family` and `Master::footprint` are indices into the master's own library:
/// call [`LibSet::lib_of`] before reading them.
///
/// Two sets are equal when they have the same corner and the same digests in the same
/// order. The paths do not count.
#[derive(Debug, Clone)]
pub struct LibSet {
    /// The name of the corner.
    pub corner: String,
    /// The libraries, in `LibCellId` order. Never empty for a set made by [`LibSet::load`] or
    /// [`LibSet::from_libraries`].
    pub libs: Vec<LoadedLib>,
}

impl PartialEq for LibSet {
    fn eq(&self, other: &Self) -> bool {
        self.corner == other.corner
            && self.libs.len() == other.libs.len()
            && self
                .libs
                .iter()
                .zip(&other.libs)
                .all(|(a, b)| a.digest == b.digest)
    }
}

impl Eq for LibSet {}

/// Why a library set could not be made.
#[derive(thiserror::Error, Debug, Clone, PartialEq)]
pub enum LibSetError {
    /// A library file did not decode.
    #[error("{path}: {error}")]
    Library {
        /// The path of the file.
        path: String,
        /// Why it did not decode.
        error: LibraryError,
    },
    /// A library file could not be read.
    #[error("cannot read library {path}: {message}")]
    Read {
        /// The path of the file.
        path: String,
        /// The kind of failure.
        kind: std::io::ErrorKind,
        /// The system message.
        message: String,
    },
    /// Two libraries define a cell of the same name.
    #[error("cell {name} is defined in {first} and in {second}")]
    DuplicateCell {
        /// The cell name.
        name: String,
        /// The path of the first library that defines it.
        first: String,
        /// The path of the second one.
        second: String,
    },
    /// A library has another database unit than the first one.
    #[error("{path} has {found} DBU per micron, the first library has {expected}")]
    Dbu {
        /// The path of the library.
        path: String,
        /// Its database units per micron.
        found: u32,
        /// The value of the first library.
        expected: u32,
    },
    /// A library has other layers or sites than the first one, or the set has too many cells.
    #[error("{path}: {what}")]
    Lists {
        /// The path of the library.
        path: String,
        /// What differs.
        what: String,
    },
    /// No library was given.
    #[error("a library set needs at least one library")]
    Empty,
}

impl From<LibSetError> for Diagnostic {
    fn from(e: LibSetError) -> Self {
        let code: Code = match &e {
            LibSetError::Library { error, .. } => {
                // The SCL code of the decode error, with the path in the message.
                let mut d = Diagnostic::from(error.clone());
                d.message = e.to_string();
                return d;
            }
            LibSetError::Read { .. } => DB0206,
            LibSetError::DuplicateCell { .. } => DB0201,
            LibSetError::Dbu { .. } => DB0202,
            LibSetError::Lists { .. } => DB0203,
            LibSetError::Empty => DB0204,
        };
        Diagnostic::new(code, e.to_string())
    }
}

impl LibSet {
    /// Reads and decodes the `.sclib` files at `paths`, in order.
    ///
    /// # Errors
    /// [`LibSetError::Read`] when a file cannot be read, [`LibSetError::Library`] when it does
    /// not decode, and any error of [`LibSet::from_libraries`].
    pub fn load(corner: &str, paths: &[String]) -> Result<LibSet, LibSetError> {
        let libs = paths
            .iter()
            .map(|p| load_one(p))
            .collect::<Result<Vec<_>, _>>()?;
        Self::from_libraries(corner, libs)
    }

    /// Makes a set from libraries that are already in memory.
    ///
    /// The digests are taken as given.
    ///
    /// # Errors
    /// [`LibSetError::Empty`] without libraries. [`LibSetError::Library`] when a library fails
    /// [`Library::validate`]. [`LibSetError::Dbu`] and
    /// [`LibSetError::Lists`] when a later library differs from the first in its database unit
    /// or in its layer or site list, or has another model of the wires. [`LibSetError::DuplicateCell`] when two cells share a
    /// name. [`LibSetError::Lists`] also when the set has more cells than a [`LibCellId`] can
    /// number.
    pub fn from_libraries(corner: &str, libs: Vec<LoadedLib>) -> Result<LibSet, LibSetError> {
        let Some(first) = libs.first() else {
            return Err(LibSetError::Empty);
        };
        let mut cells: u64 = 0;
        let mut seen: HashMap<&str, &str> = HashMap::new();
        for l in &libs {
            let lib = &*l.library;
            // `cell` searches the masters by name, so they must be sorted.
            lib.validate().map_err(|error| LibSetError::Library {
                path: l.path.clone(),
                error,
            })?;
            if lib.dbu_per_micron != first.library.dbu_per_micron {
                return Err(LibSetError::Dbu {
                    path: l.path.clone(),
                    found: lib.dbu_per_micron,
                    expected: first.library.dbu_per_micron,
                });
            }
            for (what, same) in [
                (
                    "layer list differs from the first library",
                    lib.layers == first.library.layers,
                ),
                (
                    "model of the wires differs from the first library",
                    lib.rc_model.is_none() || lib.rc_model == first.library.rc_model,
                ),
                // A library without sites (the view of a memory macro on a kit whose sites are
                // in the cell LEF) has no master that names a site.
                (
                    "site list differs from the first library",
                    lib.sites.is_empty() || lib.sites == first.library.sites,
                ),
            ] {
                if !same {
                    return Err(LibSetError::Lists {
                        path: l.path.clone(),
                        what: what.to_owned(),
                    });
                }
            }
            cells += lib.masters.len() as u64;
            if u32::try_from(cells).is_err() {
                return Err(LibSetError::Lists {
                    path: l.path.clone(),
                    what: "the set has more cells than a cell ID can number".to_owned(),
                });
            }
            for m in &lib.masters {
                if let Some(prev) = seen.insert(&m.name, &l.path) {
                    return Err(LibSetError::DuplicateCell {
                        name: m.name.clone(),
                        first: prev.to_owned(),
                        second: l.path.clone(),
                    });
                }
            }
        }
        Ok(LibSet {
            corner: corner.to_owned(),
            libs,
        })
    }

    /// The ID of the cell named `name`.
    #[must_use]
    pub fn cell(&self, name: &str) -> Option<LibCellId> {
        let mut base = 0u32;
        for l in &self.libs {
            let masters = &l.library.masters;
            if let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(name)) {
                return Some(LibCellId::new(base + u32::try_from(i).ok()?));
            }
            base += u32::try_from(masters.len()).ok()?;
        }
        None
    }

    /// The ID of the cell named `name` in the library named `library`: the library the
    /// command of a constraint names, so a cell of the same name in another library of the
    /// set is never taken for it.
    #[must_use]
    pub fn cell_in(&self, library: &str, name: &str) -> Option<LibCellId> {
        let mut base = 0u32;
        for l in &self.libs {
            let masters = &l.library.masters;
            if l.library.name == library {
                let i = masters
                    .binary_search_by(|m| m.name.as_str().cmp(name))
                    .ok()?;
                return Some(LibCellId::new(base + u32::try_from(i).ok()?));
            }
            base += u32::try_from(masters.len()).ok()?;
        }
        None
    }

    /// The master of `id`.
    ///
    /// # Panics
    /// Panics when `id` is not below [`LibSet::cell_count`].
    #[must_use]
    pub fn master(&self, id: LibCellId) -> &Master {
        let (lib, index) = self.lib_of(id);
        &self.libs[lib].library.masters[index as usize]
    }

    /// The library of `id` and the index of the cell inside that library.
    ///
    /// # Panics
    /// Panics when `id` is not below [`LibSet::cell_count`].
    #[must_use]
    pub fn lib_of(&self, id: LibCellId) -> (usize, u32) {
        let mut rest = id.raw();
        for (i, l) in self.libs.iter().enumerate() {
            let n = u32::try_from(l.library.masters.len()).unwrap_or(u32::MAX);
            if rest < n {
                return (i, rest);
            }
            rest -= n;
        }
        panic!("{id} is not a cell of the library set");
    }

    /// The number of cells in all libraries.
    #[must_use]
    pub fn cell_count(&self) -> u32 {
        let total: usize = self.libs.iter().map(|l| l.library.masters.len()).sum();
        u32::try_from(total).unwrap_or(u32::MAX)
    }

    /// The extraction pattern tables of the technology: those of the first library, like
    /// [`LibSet::layers`]; `None` when it was built without them.
    #[must_use]
    pub fn rcx_rules(&self) -> Option<&craft_rcx_rules::Rules> {
        self.libs.first().and_then(|l| l.library.rcx_rules())
    }

    /// The width of a wire on `layer` that gives none: the width of the layer, or the larger one that
    /// the technology has for a wire against the direction of the layer (`along_x` tells whether
    /// the wire runs along x).
    #[must_use]
    pub fn wire_width(&self, layer: LayerId, along_x: bool) -> Dbu {
        let Some(l) = self.layers().get(layer.index()) else {
            return 0;
        };
        let against = match l.direction {
            Some(crate::library::Direction::Horizontal) => !along_x,
            Some(crate::library::Direction::Vertical) => along_x,
            _ => false,
        };
        let wide = self.libs.first().filter(|_| against).and_then(|f| {
            let list = &f.library.extra.wrong_way_widths;
            let i = list.binary_search_by_key(&layer, |w| w.0).ok()?;
            Some(list[i].1)
        });
        wide.unwrap_or(l.width)
    }

    /// The obstructions of `cell` that are for the router only, as places in
    /// [`Master::obstructions`], ascending.
    #[must_use]
    pub fn router_only(&self, cell: LibCellId) -> &[u32] {
        let mut rest = cell.raw();
        for l in &self.libs {
            let n = u32::try_from(l.library.masters.len()).unwrap_or(u32::MAX);
            if rest < n {
                return l.library.extra.router_only(LibCellId::new(rest));
            }
            rest -= n;
        }
        &[]
    }

    /// The model of the wires and vias: that of the first library, like [`LibSet::layers`];
    /// `None` when it was built without one.
    #[must_use]
    pub fn rc_model(&self) -> Option<&crate::library::RcModel> {
        self.libs
            .first()
            .and_then(|l| l.library.rc_model.as_deref())
    }

    /// The layers. A [`LayerId`] is an index into this list.
    #[must_use]
    pub fn layers(&self) -> &[Layer] {
        self.libs.first().map_or(&[], |l| &l.library.layers)
    }

    /// The vias of the technology: those of the first library. A [`crate::ViaRef::Lib`] is
    /// an index into this list.
    #[must_use]
    pub fn vias(&self) -> &[crate::library::ViaDef] {
        self.libs.first().map_or(&[], |l| &l.library.route.vias)
    }

    /// The via rules of the technology (`VIARULE`, with or without `GENERATE`): those of the
    /// first library, like [`LibSet::vias`].
    #[must_use]
    pub fn via_rules(&self) -> &[crate::library::ViaRule] {
        self.libs
            .first()
            .map_or(&[], |l| &l.library.route.via_rules)
    }

    /// The ID of the layer named `name`.
    #[must_use]
    pub fn layer(&self, name: &str) -> Option<LayerId> {
        let i = self.layers().iter().position(|l| l.name == name)?;
        Some(LayerId::new(u32::try_from(i).ok()?))
    }

    /// The ID of the site named `name`.
    #[must_use]
    pub fn site(&self, name: &str) -> Option<SiteId> {
        let i = self.sites().iter().position(|s| s.name == name)?;
        Some(SiteId::new(u32::try_from(i).ok()?))
    }

    /// The sites. A [`SiteId`] is an index into this list.
    #[must_use]
    pub fn sites(&self) -> &[Site] {
        self.libs.first().map_or(&[], |l| &l.library.sites)
    }

    /// The routing rules of each layer (`Library.route.layers`) of the first library, like
    /// [`LibSet::vias`]: one entry per layer, or none for a library without a technology LEF.
    #[must_use]
    pub fn layer_rules(&self) -> &[crate::library::LayerRules] {
        self.libs.first().map_or(&[], |l| &l.library.route.layers)
    }

    /// The manufacturing grid in DBU of the first library; 0 for a set without libraries.
    #[must_use]
    pub fn manufacturing_grid(&self) -> Dbu {
        self.libs
            .first()
            .map_or(0, |l| l.library.manufacturing_grid)
    }

    /// Database units per micron, shared by all libraries. 0 for a set without libraries.
    #[must_use]
    pub fn dbu_per_micron(&self) -> u32 {
        self.libs.first().map_or(0, |l| l.library.dbu_per_micron)
    }
}

/// Opens a `.sclib` file and reads its body digest from the header.
///
/// The path must name a regular file, so a directory or a pipe cannot block or force a large
/// read. The body is not read; see [`finish_lib`].
pub(crate) fn open_lib(path: &str) -> Result<(std::fs::File, [u8; 32]), LibSetError> {
    let read_err = |e: &std::io::Error| LibSetError::Read {
        path: path.to_owned(),
        kind: e.kind(),
        message: e.to_string(),
    };
    let not_file = || LibSetError::Read {
        path: path.to_owned(),
        kind: std::io::ErrorKind::InvalidInput,
        message: "not a regular file".to_owned(),
    };
    // The first check does not open the path, so a pipe cannot block it.
    if !std::fs::metadata(path).map_err(|e| read_err(&e))?.is_file() {
        return Err(not_file());
    }
    let mut file = std::fs::File::open(path).map_err(|e| read_err(&e))?;
    if !file.metadata().map_err(|e| read_err(&e))?.is_file() {
        return Err(not_file());
    }
    let digest = crate::library::format::body_digest(&mut file)
        .map_err(|e| read_err(&e))?
        .map_err(|error| LibSetError::Library {
            path: path.to_owned(),
            error,
        })?;
    Ok((file, digest))
}

/// Reads and decodes the whole file that [`open_lib`] opened.
pub(crate) fn finish_lib(
    path: &str,
    mut file: std::fs::File,
    digest: [u8; 32],
) -> Result<LoadedLib, LibSetError> {
    use std::io::{Read, Seek};

    let read_err = |e: &std::io::Error| LibSetError::Read {
        path: path.to_owned(),
        kind: e.kind(),
        message: e.to_string(),
    };
    file.rewind().map_err(|e| read_err(&e))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| read_err(&e))?;
    let (library, _, _) = crate::library::decode(&bytes).map_err(|error| LibSetError::Library {
        path: path.to_owned(),
        error,
    })?;
    Ok(LoadedLib {
        path: path.to_owned(),
        digest,
        library: Arc::new(library),
    })
}

/// Reads one `.sclib` file.
pub(crate) fn load_one(path: &str) -> Result<LoadedLib, LibSetError> {
    let (file, digest) = open_lib(path)?;
    finish_lib(path, file, digest)
}

#[cfg(test)]
pub(crate) mod testlib {
    //! Small libraries for tests.

    use std::path::Path;

    use craft_core::geom::Point;
    use craft_core::id::{FootprintId, SiteId};

    use crate::library::model::{
        DelayKind, Direction, Footprint, LayerKind, MasterClass, Symmetry,
    };
    use crate::library::{Layer, Library, Master, Meta, Site, SiteClass};

    /// A library with the given cells (any order) and layers. One site, `unit`.
    pub(crate) fn tiny(name: &str, cells: &[&str], layers: &[&str]) -> Library {
        let mut names: Vec<&str> = cells.to_vec();
        names.sort_unstable();
        let masters: Vec<Master> = names
            .iter()
            .map(|n| Master {
                fixed_mask: false,
                mask_shift: Vec::new(),
                name: (*n).to_owned(),
                class: MasterClass::Core,
                size: Point { x: 460, y: 2720 },
                site: Some(SiteId::new(0)),
                symmetry: Symmetry::default(),
                area_um2: None,
                dont_use: false,
                special: Vec::new(),
                has_liberty: false,
                liberty_footprint: None,
                vt_class: None,
                estimated: false,
                buses: Vec::new(),
                pins: vec![],
                obstructions: vec![],
                seq: None,
                arcs: vec![],
                family: None,
                footprint: FootprintId::new(0),
                io: None,
                frame: crate::library::MasterFrame::default(),
                leakage_nw: None,
                leakage_states: Vec::new(),
                low_power: crate::library::MasterLowPower::default(),
            })
            .collect();
        let members = (0..masters.len())
            .map(|i| craft_core::id::LibCellId::new(u32::try_from(i).unwrap()))
            .collect();
        Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: crate::library::LibraryExtra::default(),
            route: crate::library::RouteRules::default(),
            name: name.to_owned(),
            dbu_per_micron: 1000,
            manufacturing_grid: 5,
            delay: DelayKind::Unit { delay_ps: 1.0 },
            ref_slew: None,
            thresholds: crate::library::Thresholds::default(),
            design_rules: crate::library::DesignRules::default(),
            wire_loads: crate::library::WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
            inputs: vec![],
            layers: layers
                .iter()
                .map(|l| Layer {
                    masks: None,
                    name: (*l).to_owned(),
                    kind: LayerKind::Routing,
                    direction: Some(Direction::Horizontal),
                    pitch: Point { x: 340, y: 340 },
                    offset: Point { x: 170, y: 170 },
                    width: 140,
                    r_kohm_per_um: None,
                    c_ff_per_um: None,
                    via_r_kohm: None,
                })
                .collect(),
            sites: vec![Site {
                name: "unit".to_owned(),
                class: SiteClass::Core,
                size: Point { x: 460, y: 2720 },
                symmetry: Symmetry::default(),
            }],
            masters,
            families: vec![],
            footprints: if cells.is_empty() {
                vec![]
            } else {
                vec![Footprint { members }]
            },
        }
    }

    /// A model of the wires of `layers` at `temp_c`.
    pub(crate) fn model(layers: &[&str], temp_c: f64) -> std::sync::Arc<crate::library::RcModel> {
        let content = craft_rckit::testing::content(layers, craft_rckit::testing::Second::Plates);
        let choices = crate::library::RcChoices {
            corner: "test".to_owned(),
            temp_c,
            track_fill: 0.5,
            nominal_resistance: Vec::new(),
            layers: layers.iter().map(|n| Some((*n).to_owned())).collect(),
        };
        let bytes = craft_rckit::testing::bytes(content);
        let model = crate::library::RcModel::new("m", bytes, choices).unwrap();
        std::sync::Arc::new(model)
    }

    /// Writes `lib` as `file` in `dir` and returns the path as a string.
    pub(crate) fn write_lib(dir: &Path, file: &str, lib: &Library) -> String {
        let bytes = crate::library::encode(
            lib,
            [0; 32],
            &Meta {
                tool_version: "test".to_owned(),
                input_paths: vec![],
            },
        )
        .unwrap();
        let path = dir.join(file);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::testlib::{tiny, write_lib};
    use super::*;
    use craft_api::diag::Diagnostic;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn code(e: LibSetError) -> String {
        Diagnostic::from(e).code().as_str().to_owned()
    }

    #[test]
    fn load_two_libraries() {
        let tmp = dir();
        let a = write_lib(
            tmp.path(),
            "a.sclib",
            &tiny("a", &["NAND", "AND", "BUF"], &["met1"]),
        );
        let b = write_lib(tmp.path(), "b.sclib", &tiny("b", &["INV", "OR"], &["met1"]));
        let set = LibSet::load("tt", &[a.clone(), b.clone()]).unwrap();
        assert_eq!(set.corner, "tt");
        assert_eq!(set.cell_count(), 5);
        assert_eq!(set.libs[0].path, a);
        assert_eq!(set.libs[1].path, b);
        // The first library in its own name order, then the second.
        let names: Vec<&str> = (0..5)
            .map(|i| set.master(LibCellId::new(i)).name.as_str())
            .collect();
        assert_eq!(names, ["AND", "BUF", "NAND", "INV", "OR"]);
        assert_eq!(set.cell("AND"), Some(LibCellId::new(0)));
        assert_eq!(set.cell("INV"), Some(LibCellId::new(3)));
        let first = u32::try_from(set.libs[0].library.masters.len()).unwrap();
        assert_eq!(set.cell("INV"), Some(LibCellId::new(first)));
        assert_eq!(set.cell("nothing"), None);
        assert_eq!(set.lib_of(LibCellId::new(2)), (0, 2));
        assert_eq!(set.lib_of(LibCellId::new(3)), (1, 0));
        assert_eq!(set.lib_of(LibCellId::new(4)), (1, 1));
        assert_eq!(set.layers().len(), 1);
        assert_eq!(set.layer("met1"), Some(LayerId::new(0)));
        assert_eq!(set.layer("met9"), None);
        assert_eq!(set.site("unit"), Some(SiteId::new(0)));
        assert_eq!(set.sites().len(), 1);
        assert_eq!(set.dbu_per_micron(), 1000);
        // The digest is the body hash of the header.
        let want = set.libs[0].library.digest().unwrap();
        assert_eq!(set.libs[0].digest, want);
    }

    #[test]
    fn duplicate_cell_across_libraries() {
        let tmp = dir();
        let a = write_lib(
            tmp.path(),
            "a.sclib",
            &tiny("a", &["INV", "AND"], &["met1"]),
        );
        let b = write_lib(tmp.path(), "b.sclib", &tiny("b", &["INV"], &["met1"]));
        let e = LibSet::load("tt", &[a.clone(), b.clone()]).unwrap_err();
        assert_eq!(
            e,
            LibSetError::DuplicateCell {
                name: "INV".into(),
                first: a,
                second: b
            }
        );
        assert_eq!(code(e), "DB0201");
    }

    #[test]
    fn dbu_mismatch() {
        let tmp = dir();
        let a = write_lib(tmp.path(), "a.sclib", &tiny("a", &["X"], &["met1"]));
        let mut other = tiny("b", &["Y"], &["met1"]);
        other.dbu_per_micron = 2000;
        let b = write_lib(tmp.path(), "b.sclib", &other);
        let e = LibSet::load("tt", &[a, b.clone()]).unwrap_err();
        assert_eq!(
            e,
            LibSetError::Dbu {
                path: b,
                found: 2000,
                expected: 1000
            }
        );
        assert_eq!(code(e), "DB0202");
    }

    #[test]
    fn layer_mismatch() {
        let tmp = dir();
        let a = write_lib(tmp.path(), "a.sclib", &tiny("a", &["X"], &["met1"]));
        let b = write_lib(tmp.path(), "b.sclib", &tiny("b", &["Y"], &["met1", "met2"]));
        let e = LibSet::load("tt", &[a, b.clone()]).unwrap_err();
        assert!(
            matches!(&e, LibSetError::Lists { path, what } if path == &b && what.contains("layer"))
        );
        assert_eq!(code(e), "DB0203");
    }

    /// Breaks when a set has two models of the wires, of which only the first would be read.
    #[test]
    fn another_model_of_the_wires_is_a_mismatch() {
        use super::testlib::model;
        let set = |models: [Option<f64>; 2]| {
            let libs = ["a", "b"].into_iter().zip(models);
            let libs = libs.map(|(name, temp_c)| {
                let mut l = tiny(name, &[name], &["met1"]);
                l.rc_model = temp_c.map(|t| model(&["met1"], t));
                LoadedLib {
                    path: name.to_owned(),
                    digest: [0; 32],
                    library: std::sync::Arc::new(l),
                }
            });
            LibSet::from_libraries("tt", libs.collect())
        };
        assert!(set([Some(25.0), Some(25.0)]).is_ok());
        assert!(set([Some(25.0), None]).is_ok());
        for two in [[Some(25.0), Some(35.0)], [None, Some(25.0)]] {
            let e = set(two).unwrap_err();
            assert!(
                matches!(&e, LibSetError::Lists { path, what } if path == "b" && what.contains("model")),
                "{e:?}"
            );
        }
    }

    #[test]
    fn site_mismatch() {
        let tmp = dir();
        let a = write_lib(tmp.path(), "a.sclib", &tiny("a", &["X"], &["met1"]));
        let mut other = tiny("b", &["Y"], &["met1"]);
        other.sites[0].name = "other".into();
        let b = write_lib(tmp.path(), "b.sclib", &other);
        let e = LibSet::load("tt", &[a, b.clone()]).unwrap_err();
        assert!(
            matches!(&e, LibSetError::Lists { path, what } if path == &b && what.contains("site"))
        );
        assert_eq!(code(e), "DB0203");
    }

    #[test]
    fn a_library_without_sites_joins_a_set_with_sites() {
        let tmp = dir();
        let a = write_lib(tmp.path(), "a.sclib", &tiny("a", &["X"], &["met1"]));
        let mut view = tiny("b", &["Y"], &["met1"]);
        view.sites.clear();
        for m in &mut view.masters {
            m.site = None;
        }
        let b = write_lib(tmp.path(), "b.sclib", &view);
        LibSet::load("tt", &[a, b]).unwrap();
    }

    #[test]
    fn unsorted_masters_are_rejected() {
        let mut lib = tiny("a", &["AND", "BUF"], &["met1"]);
        lib.masters.swap(0, 1);
        let loaded = LoadedLib {
            path: "mem.sclib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        };
        let e = LibSet::from_libraries("tt", vec![loaded]).unwrap_err();
        assert!(matches!(&e, LibSetError::Library { path, .. } if path == "mem.sclib"));
        assert!(Diagnostic::from(e).code().as_str().starts_with("SCL"));
    }

    #[test]
    fn directory_is_not_a_library() {
        let tmp = dir();
        let p = tmp.path().to_string_lossy().into_owned();
        let e = LibSet::load("tt", &[p]).unwrap_err();
        assert!(matches!(&e, LibSetError::Read { .. }));
        assert_eq!(code(e), "DB0206");
    }

    #[cfg(unix)]
    #[test]
    fn fifo_is_not_a_library_and_does_not_block() {
        let tmp = dir();
        let path = tmp.path().join("pipe.sclib");
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        let p = path.to_string_lossy().into_owned();
        let e = LibSet::load("tt", &[p]).unwrap_err();
        assert!(matches!(&e, LibSetError::Read { .. }));
        assert_eq!(code(e), "DB0206");
    }

    #[test]
    fn no_library_is_empty() {
        let e = LibSet::load("tt", &[]).unwrap_err();
        assert_eq!(e, LibSetError::Empty);
        assert_eq!(code(e), "DB0204");
    }

    #[test]
    fn library_file_unreadable() {
        let tmp = dir();
        let missing = tmp.path().join("none.sclib").to_string_lossy().into_owned();
        let e = LibSet::load("tt", std::slice::from_ref(&missing)).unwrap_err();
        assert!(matches!(&e, LibSetError::Read { path, .. } if path == &missing));
        assert_eq!(code(e), "DB0206");
    }

    #[test]
    fn corrupt_library_gives_its_scl_code() {
        let tmp = dir();
        let path = tmp.path().join("bad.sclib");
        std::fs::write(&path, b"not a library").unwrap();
        let p = path.to_string_lossy().into_owned();
        let e = LibSet::load("tt", std::slice::from_ref(&p)).unwrap_err();
        let d = Diagnostic::from(e);
        assert!(
            d.code().as_str().starts_with("SCL"),
            "{}",
            d.code().as_str()
        );
        assert!(d.message.contains(&p));
    }

    #[test]
    fn equality_is_corner_and_digests() {
        let tmp = dir();
        let lib = tiny("a", &["X"], &["met1"]);
        let a = write_lib(tmp.path(), "a.sclib", &lib);
        let copy = write_lib(tmp.path(), "copy.sclib", &lib);
        let other = write_lib(tmp.path(), "o.sclib", &tiny("o", &["Z"], &["met1"]));
        let base = LibSet::load("tt", std::slice::from_ref(&a)).unwrap();
        assert_eq!(base, LibSet::load("tt", &[copy]).unwrap());
        assert_ne!(base, LibSet::load("ss", &[a]).unwrap());
        assert_ne!(base, LibSet::load("tt", &[other]).unwrap());
    }

    mod txn {
        use craft_api::diag::ObjRef;
        use craft_core::geom::{Point, Rect};

        use super::*;
        use crate::db::Db;
        use crate::error::DbError;
        use crate::tables::{BlockageKind, MasterRef, PortDir, TrackDir};

        fn pt(x: i32, y: i32) -> Point {
            Point { x, y }
        }

        /// Two libraries, five cells, two layers, in `dir`.
        fn two_libs(dir: &std::path::Path) -> LibSet {
            let a = write_lib(
                dir,
                "a.sclib",
                &tiny("a", &["AND", "BUF", "NAND"], &["met1", "met2"]),
            );
            let b = write_lib(
                dir,
                "b.sclib",
                &tiny("b", &["INV", "OR"], &["met1", "met2"]),
            );
            LibSet::load("tt", &[a, b]).unwrap()
        }

        fn loaded(dir: &std::path::Path) -> Db {
            let mut db = Db::new();
            let mut t = db.begin();
            t.set_libs(two_libs(dir)).unwrap();
            let _ = t.commit("libs");
            db
        }

        #[test]
        fn set_libs_twice() {
            let tmp = dir();
            let mut db = loaded(tmp.path());
            let before = db.snapshot().design.libs.clone();
            let mut t = db.begin();
            let e = t.set_libs(two_libs(tmp.path())).unwrap_err();
            assert_eq!(e, DbError::LibsLoaded);
            assert_eq!(Diagnostic::from(e).code().as_str(), "DB0205");
            let _ = t.commit("again");
            assert_eq!(db.snapshot().design.libs, before);
            assert_eq!(db.history().len(), 2);
        }

        #[test]
        fn lib_cell_id_checked() {
            let tmp = dir();
            let mut db = Db::new();
            let mut t = db.begin();
            let top = t.add_module("top");
            // Without a library set no cell exists.
            let none = MasterRef::LibCell(LibCellId::new(0));
            assert_eq!(
                t.add_inst(crate::ROOT_SCOPE, "u", top, none),
                Err(DbError::OutOfRange(ObjRef::LibCell(LibCellId::new(0))))
            );
            let _ = t.commit("top");
            let mut t = db.begin();
            t.set_libs(two_libs(tmp.path())).unwrap();
            let top = craft_core::id::ModuleId::new(0);
            let cell = |i| MasterRef::LibCell(LibCellId::new(i));
            assert!(t.add_inst(crate::ROOT_SCOPE, "last", top, cell(4)).is_ok());
            let e = t
                .add_inst(crate::ROOT_SCOPE, "past", top, cell(5))
                .unwrap_err();
            assert_eq!(e, DbError::OutOfRange(ObjRef::LibCell(LibCellId::new(5))));
            assert_eq!(Diagnostic::from(e).code().as_str(), "DB0002");
            // The failed call left no instance behind.
            assert_eq!(t.design().insts.len(), 1);
        }

        #[test]
        fn undo_unloads_library() {
            let tmp = dir();
            let mut db = loaded(tmp.path());
            let set = db.snapshot().design.libs.clone().unwrap();
            assert_eq!(set.cell_count(), 5);
            db.undo().unwrap();
            assert!(db.snapshot().design.libs.is_none());
            db.redo().unwrap();
            assert_eq!(db.snapshot().design.libs.as_deref(), Some(&*set));
            // A new library set can be loaded after an undo.
            db.undo().unwrap();
            let mut t = db.begin();
            t.set_libs(two_libs(tmp.path())).unwrap();
            let _ = t.commit("again");
            let ops = &db.history().last().unwrap().ops;
            assert!(matches!(
                ops.as_slice(),
                [crate::journal::Op::SetLibs { .. }]
            ));
        }

        #[test]
        fn layers_are_checked_against_the_set() {
            let tmp = dir();
            let mut db = loaded(tmp.path());
            let mut t = db.begin();
            let top = t.add_module("top");
            let net = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
            let l = LayerId::new;
            let unknown = |e: DbError, id: u32| {
                assert_eq!(e, DbError::UnknownLayer(l(id)));
                assert_eq!(Diagnostic::from(e).code().as_str(), "DB0010");
            };
            // Layers 0 and 1 exist; layer 2 does not.
            assert!(t.add_track(l(1), TrackDir::X, 0, 1, 1).is_ok());
            unknown(t.add_track(l(2), TrackDir::X, 0, 1, 1).unwrap_err(), 2);
            let r = Rect::new(pt(0, 0), pt(1, 1));
            assert!(
                t.add_blockage(BlockageKind::Routing, r, 0.0, Some(l(1)))
                    .is_ok()
            );
            unknown(
                t.add_blockage(BlockageKind::Routing, r, 0.0, Some(l(2)))
                    .unwrap_err(),
                2,
            );
            assert!(
                t.add_seg(crate::Seg::wire(net, l(1), pt(0, 0), pt(0, 5), 1))
                    .is_ok()
            );
            unknown(
                t.add_seg(crate::Seg::wire(net, l(2), pt(0, 0), pt(0, 5), 1))
                    .unwrap_err(),
                2,
            );
            let port = t.add_port(top, "p", None, PortDir::Input).unwrap();
            t.set_top(Some(top)).unwrap();
            let pin = t.add_io_pin(port).unwrap();
            assert!(t.set_io_pin_shape(pin, Some(l(1)), r).is_ok());
            assert!(t.set_io_pin_shape(pin, None, r).is_ok());
            unknown(t.set_io_pin_shape(pin, Some(l(2)), r).unwrap_err(), 2);
            // Failed calls changed nothing.
            let d = t.design();
            assert_eq!((d.tracks.len(), d.blockages.len(), d.segs.len()), (1, 1, 1));
            assert_eq!(d.io_pins.layer_of(pin), None);
        }

        #[test]
        fn layers_are_free_without_a_set() {
            let mut db = Db::new();
            let mut t = db.begin();
            assert!(t.add_track(LayerId::new(99), TrackDir::X, 0, 1, 1).is_ok());
        }

        #[test]
        fn set_libs_checks_layers_already_in_use() {
            let tmp = dir();
            let mut db = Db::new();
            let mut t = db.begin();
            t.add_track(LayerId::new(2), TrackDir::X, 0, 1, 1).unwrap();
            let e = t.set_libs(two_libs(tmp.path())).unwrap_err();
            assert_eq!(e, DbError::UnknownLayer(LayerId::new(2)));
            assert!(t.design().libs.is_none());
        }

        #[test]
        fn libs_survive_compact_and_names_are_interned() {
            let tmp = dir();
            let mut db = loaded(tmp.path());
            let before = db.snapshot().design.libs.clone();
            db.compact().unwrap();
            let after = db.snapshot().design;
            assert_eq!(after.libs, before);
            let names: Vec<&str> = after.names.iter().map(|n| &**n).collect();
            let set = after.libs.as_ref().unwrap();
            assert!(names.contains(&"tt"));
            assert!(names.contains(&set.libs[0].path.as_str()));
        }
    }
}
