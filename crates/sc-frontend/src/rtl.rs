//! The RTL sources of a design: the source and header texts with their include directories,
//! defines and compilation-unit mode.
//!
//! They are stored in the design as the extension [`RTL`], and written and read through
//! checkpoint sections. The slang worker reads them as the request bundle (see
//! [`crate::slang::elaborate`]). Paths are logical: relative, never a host directory.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::codes::{
    DEFINE_NAME, PATH_EMPTY_SEGMENT, PATH_OUTSIDE_ROOTS, PATH_TWICE, VHDL_LIBRARY_NAME,
};
use crate::exchange::bundle::CompilationUnit;

/// The sections of the extension. Sorted by name.
const SECTIONS: &[SectionDoc] = &[
    SectionDoc {
        name: "rtl.defines.name",
        kind: ElemKind::U32,
        doc: "Per define: the string of its name.",
    },
    SectionDoc {
        name: "rtl.defines.value",
        kind: ElemKind::U32,
        doc: "Per define: the string of its value, or u32::MAX for a define without value.",
    },
    SectionDoc {
        name: "rtl.files.kind",
        kind: ElemKind::U8,
        doc: "Per file: 0 for a SystemVerilog/Verilog source, 1 for a header, 2 for a VHDL source.",
    },
    SectionDoc {
        name: "rtl.files.library",
        kind: ElemKind::U32,
        doc: "Per file: the string of its VHDL library name, or empty for SystemVerilog/Verilog.",
    },
    SectionDoc {
        name: "rtl.files.path",
        kind: ElemKind::U32,
        doc: "Per file: the string of its logical path.",
    },
    SectionDoc {
        name: "rtl.files.text",
        kind: ElemKind::U32,
        doc: "Per file: the string of its text.",
    },
    SectionDoc {
        name: "rtl.include_dirs.path",
        kind: ElemKind::U32,
        doc: "Per include directory: the string of its logical path, in search order.",
    },
    SectionDoc {
        name: "rtl.strings.bytes",
        kind: ElemKind::U8,
        doc: "Text of the string pool.",
    },
    SectionDoc {
        name: "rtl.strings.offsets",
        kind: ElemKind::U64,
        doc: "Running byte offsets of the strings in the string pool.",
    },
    SectionDoc {
        name: "rtl.unit.kind",
        kind: ElemKind::U8,
        doc: "One row: 0 when all files are one compilation unit, 1 for one unit per file.",
    },
];

/// The RTL sources of a design.
pub static RTL: ExtensionDef = ExtensionDef {
    name: "rtl",
    about: "The RTL sources: file texts, include directories, defines and the unit mode.",
    sections: SECTIONS,
    load,
};

/// The value on disk of a define without value.
const NO_VALUE: u32 = u32::MAX;

const DEFINES_NAME: usize = 0;
const DEFINES_VALUE: usize = 1;
const FILES_KIND: usize = 2;
const FILES_LIBRARY: usize = 3;
const FILES_PATH: usize = 4;
const FILES_TEXT: usize = 5;
const INCLUDE_DIRS_PATH: usize = 6;
const STRINGS_BYTES: usize = 7;
const STRINGS_OFFSETS: usize = 8;
const UNIT_KIND: usize = 9;

/// What a file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// A `SystemVerilog`/Verilog source file, compiled in the order given.
    Source,
    /// A `SystemVerilog`/Verilog header, reachable through `` `include ``.
    Header,
    /// A VHDL source file, compiled into its target library in the order given.
    Vhdl,
}

impl FileKind {
    const fn code(self) -> u8 {
        match self {
            FileKind::Source => 0,
            FileKind::Header => 1,
            FileKind::Vhdl => 2,
        }
    }

    const fn from_code(c: u8) -> Option<FileKind> {
        match c {
            0 => Some(FileKind::Source),
            1 => Some(FileKind::Header),
            2 => Some(FileKind::Vhdl),
            _ => None,
        }
    }
}

const fn unit_code(u: CompilationUnit) -> u8 {
    match u {
        CompilationUnit::Single => 0,
        CompilationUnit::PerFile => 1,
    }
}

const fn unit_from_code(c: u8) -> Option<CompilationUnit> {
    match c {
        0 => Some(CompilationUnit::Single),
        1 => Some(CompilationUnit::PerFile),
        _ => None,
    }
}

/// The input of [`Rtl::new`]. Paths are logical.
#[derive(Clone, Debug)]
pub struct RtlInput {
    /// The source files as (logical path, text), in compilation order.
    pub sources: Vec<(String, String)>,
    /// The headers as (logical path, text).
    pub headers: Vec<(String, String)>,
    /// The logical directories searched for includes, in order.
    pub include_dirs: Vec<String>,
    /// The macro definitions as (name, value).
    pub defines: Vec<(String, Option<String>)>,
    /// How the files form compilation units.
    pub unit: CompilationUnit,
}

/// Whether `name` is a macro name: `[A-Za-z_][A-Za-z0-9_$]*`.
fn valid_define(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Whether `name` is a basic VHDL identifier: `[A-Za-z][A-Za-z0-9_]*` (IEEE Std 1076-2008 15.4.2).
fn valid_vhdl_library(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What is wrong with a logical path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PathFault {
    /// A leading `/`, a `..` segment or a `.` segment.
    Escapes,
    /// An empty path or an empty segment.
    EmptySegment,
}

/// Checks the logical-path rule: no leading `/`, no `..` or `.` segment, no empty segment.
fn path_fault(path: &str) -> Option<PathFault> {
    if path.starts_with('/') || path.split('/').any(|s| s == ".." || s == ".") {
        Some(PathFault::Escapes)
    } else if path.split('/').any(str::is_empty) {
        Some(PathFault::EmptySegment)
    } else {
        None
    }
}

/// The RTL sources, as columns over one string pool.
#[derive(Clone, Debug)]
pub struct Rtl {
    defines_name: Column<u32>,
    defines_value: Column<Option<u32>>,
    files_kind: Column<FileKind>,
    files_library: Column<u32>,
    files_path: Column<u32>,
    files_text: Column<u32>,
    include_dirs_path: Column<u32>,
    strings: Column<Arc<str>>,
    unit: Column<CompilationUnit>,
}

/// The strings of the pool, in the order they were first added.
struct Pool {
    strings: Column<Arc<str>>,
    index: BTreeMap<Arc<str>, u32>,
}

impl Pool {
    fn new() -> Pool {
        Pool {
            strings: Column::new(),
            index: BTreeMap::new(),
        }
    }

    fn add(&mut self, s: &str) -> u32 {
        if let Some(i) = self.index.get(s) {
            return *i;
        }
        let a: Arc<str> = Arc::from(s);
        let i = self.strings.push(Arc::clone(&a));
        self.index.insert(a, i);
        i
    }
}

impl Rtl {
    /// Builds the sources, checking the paths and define names.
    ///
    /// # Errors
    /// `RTL0005` for each path that starts with `/` or has a `..` or `.` segment, `RTL0006` for each
    /// path with an empty segment (files and include directories), `RTL0002` for each
    /// logical path given more than once (sources and headers share
    /// one set of paths), `RTL0004` for each define name that is not an identifier.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the input is a value the caller hands over"
    )]
    pub fn new(input: RtlInput) -> Result<Rtl, Vec<Diagnostic>> {
        let mut diags = Vec::new();
        let mut seen = BTreeSet::new();
        let paths = input
            .sources
            .iter()
            .chain(&input.headers)
            .map(|(p, _)| p)
            .chain(&input.include_dirs);
        for path in paths {
            match path_fault(path) {
                Some(PathFault::Escapes) => {
                    // The path may be a host path: name only its last segment.
                    let last = path.rsplit('/').next().unwrap_or_default();
                    let name = if matches!(last, "" | "." | "..") {
                        "the path".to_owned()
                    } else {
                        format!("`{last}`")
                    };
                    diags.push(Diagnostic::new(
                        PATH_OUTSIDE_ROOTS,
                        format!(
                            "{name} is not a logical path: it is absolute or contains a \
                             `..` or `.` segment"
                        ),
                    ));
                }
                Some(PathFault::EmptySegment) => diags.push(Diagnostic::new(
                    PATH_EMPTY_SEGMENT,
                    format!("logical path `{path}` is empty or has an empty segment"),
                )),
                None => {}
            }
        }
        for (path, _) in input.sources.iter().chain(&input.headers) {
            if !seen.insert(path.as_str()) {
                diags.push(Diagnostic::new(
                    PATH_TWICE,
                    format!("logical path `{path}` is given twice"),
                ));
            }
        }
        for (name, _) in &input.defines {
            if !valid_define(name) {
                diags.push(Diagnostic::new(
                    DEFINE_NAME,
                    format!("define name `{name}` is not valid: use [A-Za-z_][A-Za-z0-9_$]*"),
                ));
            }
        }
        if !diags.is_empty() {
            return Err(diags);
        }
        let mut pool = Pool::new();
        let empty_lib = pool.add("");
        let mut rtl = Rtl {
            defines_name: Column::new(),
            defines_value: Column::new(),
            files_kind: Column::new(),
            files_library: Column::new(),
            files_path: Column::new(),
            files_text: Column::new(),
            include_dirs_path: Column::new(),
            strings: Column::new(),
            unit: Column::new(),
        };
        for (kind, files) in [
            (FileKind::Source, &input.sources),
            (FileKind::Header, &input.headers),
        ] {
            for (path, text) in files {
                rtl.files_kind.push(kind);
                rtl.files_library.push(empty_lib);
                rtl.files_path.push(pool.add(path));
                rtl.files_text.push(pool.add(text));
            }
        }
        for dir in &input.include_dirs {
            rtl.include_dirs_path.push(pool.add(dir));
        }
        for (name, value) in &input.defines {
            rtl.defines_name.push(pool.add(name));
            rtl.defines_value
                .push(value.as_deref().map(|v| pool.add(v)));
        }
        rtl.unit.push(input.unit);
        rtl.strings = pool.strings;
        Ok(rtl)
    }

    /// Builds VHDL sources as `(library, logical path, text)` in compilation order.
    ///
    /// # Errors
    /// `RTL0005` / `RTL0006` for invalid logical paths, `RTL0002` for duplicate paths,
    /// `RTL0015` for an invalid VHDL library name.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the input is a value the caller hands over"
    )]
    pub fn new_vhdl(sources: Vec<(String, String, String)>) -> Result<Rtl, Vec<Diagnostic>> {
        let mut diags = Vec::new();
        let mut seen = BTreeSet::new();
        for (lib, path, _) in &sources {
            if !valid_vhdl_library(lib) {
                diags.push(Diagnostic::new(
                    VHDL_LIBRARY_NAME,
                    format!("VHDL library name `{lib}` is not valid: use [A-Za-z][A-Za-z0-9_]*"),
                ));
            }
            match path_fault(path) {
                Some(PathFault::Escapes) => {
                    let last = path.rsplit('/').next().unwrap_or_default();
                    let name = if matches!(last, "" | "." | "..") {
                        "the path".to_owned()
                    } else {
                        format!("`{last}`")
                    };
                    diags.push(Diagnostic::new(
                        PATH_OUTSIDE_ROOTS,
                        format!(
                            "{name} is not a logical path: it is absolute or contains a \
                             `..` or `.` segment"
                        ),
                    ));
                }
                Some(PathFault::EmptySegment) => diags.push(Diagnostic::new(
                    PATH_EMPTY_SEGMENT,
                    format!("logical path `{path}` is empty or has an empty segment"),
                )),
                None => {}
            }
            if !seen.insert(path.as_str()) {
                diags.push(Diagnostic::new(
                    PATH_TWICE,
                    format!("logical path `{path}` is given twice"),
                ));
            }
        }
        if !diags.is_empty() {
            return Err(diags);
        }
        let mut pool = Pool::new();
        let mut rtl = Rtl {
            defines_name: Column::new(),
            defines_value: Column::new(),
            files_kind: Column::new(),
            files_library: Column::new(),
            files_path: Column::new(),
            files_text: Column::new(),
            include_dirs_path: Column::new(),
            strings: Column::new(),
            unit: Column::new(),
        };
        for (lib, path, text) in &sources {
            rtl.files_kind.push(FileKind::Vhdl);
            rtl.files_library.push(pool.add(&lib.to_ascii_lowercase()));
            rtl.files_path.push(pool.add(path));
            rtl.files_text.push(pool.add(text));
        }
        rtl.unit.push(CompilationUnit::Single);
        rtl.strings = pool.strings;
        Ok(rtl)
    }

    fn string(&self, id: u32) -> &str {
        self.strings.get(id)
    }

    /// Whether the stored RTL sources are VHDL.
    #[must_use]
    pub fn is_vhdl(&self) -> bool {
        self.files_kind.iter().any(|k| *k == FileKind::Vhdl)
    }

    /// The VHDL sources as `(library, logical path, text)` in compilation order.
    #[must_use]
    pub fn vhdl_sources(&self) -> Vec<(&str, &str, &str)> {
        (0..self.files_kind.len())
            .filter(|&i| *self.files_kind.get(i) == FileKind::Vhdl)
            .map(|i| {
                (
                    self.string(*self.files_library.get(i)),
                    self.string(*self.files_path.get(i)),
                    self.string(*self.files_text.get(i)),
                )
            })
            .collect()
    }

    /// The files as (kind, logical path, text): the sources in order, then the headers.
    #[must_use]
    pub fn files(&self) -> Vec<(FileKind, &str, &str)> {
        (0..self.files_kind.len())
            .map(|i| {
                (
                    *self.files_kind.get(i),
                    self.string(*self.files_path.get(i)),
                    self.string(*self.files_text.get(i)),
                )
            })
            .collect()
    }

    /// The text of the file with the logical path `path`.
    #[must_use]
    pub fn text(&self, path: &str) -> Option<&str> {
        (0..self.files_path.len())
            .find(|&i| self.string(*self.files_path.get(i)) == path)
            .map(|i| self.string(*self.files_text.get(i)))
    }

    /// The include directories in search order.
    #[must_use]
    pub fn include_dirs(&self) -> Vec<&str> {
        self.include_dirs_path
            .iter()
            .map(|i| self.string(*i))
            .collect()
    }

    /// The defines as (name, value).
    #[must_use]
    pub fn defines(&self) -> Vec<(&str, Option<&str>)> {
        (0..self.defines_name.len())
            .map(|i| {
                (
                    self.string(*self.defines_name.get(i)),
                    self.defines_value.get(i).map(|v| self.string(v)),
                )
            })
            .collect()
    }

    /// How the files form compilation units.
    #[must_use]
    pub fn unit(&self) -> CompilationUnit {
        *self.unit.get(0)
    }

    /// Whether `other` holds the same sources, libraries, options and unit mode.
    #[must_use]
    pub fn content_eq(&self, other: &Rtl) -> bool {
        self.files() == other.files()
            && self.vhdl_sources() == other.vhdl_sources()
            && self.include_dirs() == other.include_dirs()
            && self.defines() == other.defines()
            && self.unit() == other.unit()
    }
}

/// Reads and checks codes, string references, the unit row, define names and paths.
fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let n = |i: usize| SECTIONS[i].name;
    let defines_name = r.column(n(DEFINES_NAME), Some::<u32>)?;
    let defines_value = r.column(n(DEFINES_VALUE), |v| Some((v != NO_VALUE).then_some(v)))?;
    let files_kind = r.column(n(FILES_KIND), FileKind::from_code)?;
    let files_library = r.column(n(FILES_LIBRARY), Some::<u32>)?;
    let files_path = r.column(n(FILES_PATH), Some::<u32>)?;
    let files_text = r.column(n(FILES_TEXT), Some::<u32>)?;
    let include_dirs_path = r.column(n(INCLUDE_DIRS_PATH), Some::<u32>)?;
    let strings = r.strings(n(STRINGS_OFFSETS), n(STRINGS_BYTES))?;
    let unit = r.column(n(UNIT_KIND), unit_from_code)?;

    r.same_len(&[
        (n(DEFINES_NAME), defines_name.len()),
        (n(DEFINES_VALUE), defines_value.len()),
    ])?;
    let n_files = r.same_len(&[
        (n(FILES_KIND), files_kind.len()),
        (n(FILES_LIBRARY), files_library.len()),
        (n(FILES_PATH), files_path.len()),
        (n(FILES_TEXT), files_text.len()),
    ])?;
    if unit.len() != 1 {
        return Err(r.malformed(n(UNIT_KIND), "there is not exactly one row"));
    }
    let n_str = strings.len();
    let in_pool = |c: &Column<u32>, section: &str, what: &str| {
        if c.iter().any(|s| *s >= n_str) {
            Err(r.malformed(section, what))
        } else {
            Ok(())
        }
    };
    in_pool(
        &files_library,
        n(FILES_LIBRARY),
        "a library name is not a string of the pool",
    )?;
    in_pool(
        &files_path,
        n(FILES_PATH),
        "a path is not a string of the pool",
    )?;
    in_pool(
        &files_text,
        n(FILES_TEXT),
        "a text is not a string of the pool",
    )?;
    in_pool(
        &include_dirs_path,
        n(INCLUDE_DIRS_PATH),
        "a path is not a string of the pool",
    )?;
    in_pool(
        &defines_name,
        n(DEFINES_NAME),
        "a name is not a string of the pool",
    )?;
    if defines_value.iter().any(|v| v.is_some_and(|v| v >= n_str)) {
        return Err(r.malformed(n(DEFINES_VALUE), "a value is not a string of the pool"));
    }
    if defines_name.iter().any(|d| !valid_define(strings.get(*d))) {
        return Err(r.malformed(n(DEFINES_NAME), "a name is not a valid define name"));
    }
    for i in 0..n_files {
        let lib = strings.get(*files_library.get(i));
        if *files_kind.get(i) == FileKind::Vhdl && !valid_vhdl_library(lib) {
            return Err(r.malformed(n(FILES_LIBRARY), "a VHDL library name is not valid"));
        }
    }
    for (section, c) in [
        (FILES_PATH, &files_path),
        (INCLUDE_DIRS_PATH, &include_dirs_path),
    ] {
        if c.iter().any(|p| path_fault(strings.get(*p)).is_some()) {
            return Err(r.malformed(
                n(section),
                "a path starts with `/`, has a `..` or `.` segment or has an empty segment",
            ));
        }
    }
    let mut seen = BTreeSet::new();
    for i in 0..n_files {
        if !seen.insert(strings.get(*files_path.get(i))) {
            return Err(r.malformed(n(FILES_PATH), "a path is given twice"));
        }
    }
    Ok(Arc::new(Rtl {
        defines_name,
        defines_value,
        files_kind,
        files_library,
        files_path,
        files_text,
        include_dirs_path,
        strings,
        unit,
    }))
}

impl Extension for Rtl {
    fn def(&self) -> &'static ExtensionDef {
        &RTL
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let n = |i: usize| SECTIONS[i].name;
        let (offsets, bytes) =
            RawSection::strings(n(STRINGS_OFFSETS), n(STRINGS_BYTES), &self.strings)?;
        Ok(vec![
            RawSection::pod(n(DEFINES_NAME), ElemKind::U32, &self.defines_name),
            RawSection::mapped(n(DEFINES_VALUE), ElemKind::U32, &self.defines_value, |v| {
                v.unwrap_or(NO_VALUE)
            }),
            RawSection::mapped(n(FILES_KIND), ElemKind::U8, &self.files_kind, |k| k.code()),
            RawSection::pod(n(FILES_LIBRARY), ElemKind::U32, &self.files_library),
            RawSection::pod(n(FILES_PATH), ElemKind::U32, &self.files_path),
            RawSection::pod(n(FILES_TEXT), ElemKind::U32, &self.files_text),
            RawSection::pod(n(INCLUDE_DIRS_PATH), ElemKind::U32, &self.include_dirs_path),
            bytes,
            offsets,
            RawSection::mapped(n(UNIT_KIND), ElemKind::U8, &self.unit, |u| unit_code(*u)),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<Rtl>()
            .is_some_and(|o| Rtl::content_eq(self, o))
    }

    /// The RTL sources carry no region tags.
    fn retag(&self, _from: DpRegionId, _to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _region: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use sc_api::diag::Diagnostic;
    use sc_api::fact::FactSet;
    use sc_core::id::DpRegionId;
    use sc_db::checkpoint::{CheckpointHash, RawSection, read_owned, write};
    use sc_db::{Db, Extension, SectionRegistry};

    use super::*;
    use crate::exchange::bundle::CompilationUnit;

    fn reg() -> SectionRegistry {
        let mut r = SectionRegistry::core();
        r.register(&RTL).unwrap();
        r
    }

    fn s(a: &str, b: &str) -> (String, String) {
        (a.to_owned(), b.to_owned())
    }

    fn input() -> RtlInput {
        RtlInput {
            sources: vec![
                s("rtl/top.sv", "module top; endmodule\n"),
                s(
                    "rtl/leaf.sv",
                    "module leaf(input a); // \u{e9}\n endmodule\n",
                ),
            ],
            headers: vec![s("inc/defs.svh", "`define W 8\n")],
            include_dirs: vec!["inc".to_owned()],
            defines: vec![
                ("SYNTH".to_owned(), None),
                ("WIDTH".to_owned(), Some("8".to_owned())),
            ],
            unit: CompilationUnit::PerFile,
        }
    }

    fn db_with(rtl: &Rtl) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_extension(Arc::new(rtl.clone())).unwrap();
        let _ = t.commit("rtl");
        db
    }

    fn write_to(db: &Db, path: &Path) -> sc_db::checkpoint::Written {
        write(db, CheckpointHash::root(b"rtl"), "t", FactSet::new(), path).unwrap()
    }

    #[test]
    fn rtl_checkpoint_round_trip() {
        let rtl = Rtl::new(input()).unwrap();
        let db = db_with(&rtl);
        let dir = tempfile::tempdir().unwrap();
        let w = write_to(&db, &dir.path().join("a"));
        let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
        let snap = loaded.snapshot();
        let got = snap.design.ext::<Rtl>(&RTL).unwrap();
        assert!(got.content_eq(&rtl));
        assert_eq!(
            got.files(),
            vec![
                (FileKind::Source, "rtl/top.sv", "module top; endmodule\n"),
                (
                    FileKind::Source,
                    "rtl/leaf.sv",
                    "module leaf(input a); // \u{e9}\n endmodule\n"
                ),
                (FileKind::Header, "inc/defs.svh", "`define W 8\n"),
            ]
        );
        assert_eq!(got.include_dirs(), vec!["inc"]);
        assert_eq!(got.defines(), vec![("SYNTH", None), ("WIDTH", Some("8"))]);
        assert_eq!(got.unit(), CompilationUnit::PerFile);
        let mut other = input();
        other.unit = CompilationUnit::Single;
        assert!(!got.content_eq(&Rtl::new(other).unwrap()));
        let mut other = input();
        other.defines[1].1 = Some("9".to_owned());
        assert!(!got.content_eq(&Rtl::new(other).unwrap()));
        let w2 = write_to(&loaded, &dir.path().join("b"));
        assert_eq!(w.manifest_hash, w2.manifest_hash);
        assert_eq!(
            std::fs::read(dir.path().join("a")).unwrap(),
            std::fs::read(dir.path().join("b")).unwrap()
        );
    }

    #[test]
    fn rtl_rejects_duplicate_path() {
        let mut i = input();
        i.headers.push(s("rtl/top.sv", ""));
        let e = Rtl::new(i).unwrap_err();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].code().as_str(), "RTL0002");
        assert!(e[0].message.contains("`rtl/top.sv`"), "{}", e[0].message);
        assert!(e[0].message.contains("twice"), "{}", e[0].message);
    }

    #[test]
    fn rtl_rejects_bad_logical_paths() {
        let cases = [
            ("/home/u/work/top.sv", "RTL0005"),
            ("../top.sv", "RTL0005"),
            ("a/../top.sv", "RTL0005"),
            ("./a.sv", "RTL0005"),
            ("a/./b.sv", "RTL0005"),
            ("/", "RTL0005"),
            ("a/..", "RTL0005"),
            ("a//top.sv", "RTL0006"),
            ("a/", "RTL0006"),
            ("", "RTL0006"),
        ];
        for (bad, code) in cases {
            let mut i = input();
            i.sources.push(s(bad, ""));
            let e = Rtl::new(i).unwrap_err();
            assert_eq!(e.len(), 1, "{bad}");
            assert_eq!(e[0].code().as_str(), code, "{bad}");
            assert!(!e[0].message.contains("/home"), "{}", e[0].message);
            if bad == "/" || bad == "a/.." {
                assert!(e[0].message.starts_with("the path "), "{}", e[0].message);
            }
            // Include directories follow the same rule.
            let mut i = input();
            i.include_dirs.push(bad.to_owned());
            assert_eq!(Rtl::new(i).unwrap_err()[0].code().as_str(), code, "{bad}");
        }
    }

    #[test]
    fn rtl_load_rejects_bad_logical_paths() {
        // Build a value whose file 0 has a bad path as its text, and point its path at it.
        for bad in ["/abs.sv", "a/../b.sv", "a//b.sv", "./b.sv"] {
            let mut i = input();
            i.sources[0].1 = bad.to_owned();
            let other = Rtl::new(i).unwrap();
            let text = chunk_of(&other, "rtl.files.text");
            let bad_id = u32::from_le_bytes(text[0..4].try_into().unwrap());
            let mut b = chunk_of(&other, "rtl.files.path");
            put_u32(&mut b, 0, bad_id);
            let d = load_tampered(&other, "rtl.files.path", b).unwrap_err();
            assert_eq!(d.code().as_str(), "DB0106", "{bad}");
            assert!(d.message.contains("rtl.files.path"), "{}", d.message);
            let mut b = chunk_of(&other, "rtl.include_dirs.path");
            put_u32(&mut b, 0, bad_id);
            let d = load_tampered(&other, "rtl.include_dirs.path", b).unwrap_err();
            assert_eq!(d.code().as_str(), "DB0106", "{bad}");
            assert!(d.message.contains("rtl.include_dirs.path"), "{}", d.message);
        }
    }

    #[test]
    fn rtl_rejects_bad_define() {
        for bad in ["", "1X", "A-B", "A B", "A\u{e9}"] {
            let mut i = input();
            i.defines.push((bad.to_owned(), None));
            let e = Rtl::new(i).unwrap_err();
            assert_eq!(e.len(), 1, "{bad}");
            assert_eq!(e[0].code().as_str(), "RTL0004", "{bad}");
            assert!(
                e[0].message.contains(&format!("`{bad}`")),
                "{}",
                e[0].message
            );
        }
        let mut i = input();
        i.defines.push(("_a$9".to_owned(), None));
        assert!(Rtl::new(i).is_ok());
    }

    /// Writes the sections of `rtl` with one section's first chunk replaced.
    #[derive(Debug)]
    struct Tamper {
        rtl: Rtl,
        name: &'static str,
        bytes: Vec<u8>,
    }

    impl Extension for Tamper {
        fn def(&self) -> &'static sc_db::ExtensionDef {
            &RTL
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, sc_db::checkpoint::CheckpointError> {
            let mut out = self.rtl.sections()?;
            for s in &mut out {
                if s.name == self.name {
                    let bytes = &self.bytes;
                    s.rows = (bytes.len() / s.kind.size()) as u64;
                    s.chunk = Box::new(move |i| if i == 0 { bytes.clone() } else { Vec::new() });
                }
            }
            Ok(out)
        }
        fn content_eq(&self, _: &dyn Extension) -> bool {
            false
        }
        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            Vec::new()
        }
        fn dp_region_tag_end(&self) -> u32 {
            0
        }
        fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            None
        }
    }

    fn chunk_of(rtl: &Rtl, name: &str) -> Vec<u8> {
        let secs = rtl.sections().unwrap();
        let s = secs.iter().find(|s| s.name == name).unwrap();
        (s.chunk)(0)
    }

    fn load_tampered(rtl: &Rtl, name: &'static str, bytes: Vec<u8>) -> Result<Db, Diagnostic> {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_extension(Arc::new(Tamper {
            rtl: rtl.clone(),
            name,
            bytes,
        }))
        .unwrap();
        let _ = t.commit("rtl");
        let w = write(
            &db,
            CheckpointHash::root(b"t"),
            "t",
            FactSet::new(),
            &dir.path().join("a"),
        )
        .unwrap();
        read_owned(&w.file, &reg())
            .map(|(db, _)| db)
            .map_err(Diagnostic::from)
    }

    fn put_u32(bytes: &mut [u8], index: usize, v: u32) {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn rtl_load_rejects_bad_codes() {
        let rtl = Rtl::new(input()).unwrap();
        let mut kinds = chunk_of(&rtl, "rtl.files.kind");
        kinds[1] = 7;
        let d = load_tampered(&rtl, "rtl.files.kind", kinds).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("rtl.files.kind"), "{}", d.message);

        let d = load_tampered(&rtl, "rtl.unit.kind", vec![2]).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("rtl.unit.kind"), "{}", d.message);

        // The untouched value loads.
        let same = chunk_of(&rtl, "rtl.files.kind");
        assert!(load_tampered(&rtl, "rtl.files.kind", same).is_ok());
    }

    #[test]
    fn rtl_load_rejects_bad_references_and_shapes() {
        let rtl = Rtl::new(input()).unwrap();
        let n_str = {
            let secs = rtl.sections().unwrap();
            u32::try_from(
                secs.iter()
                    .find(|s| s.name == "rtl.strings.offsets")
                    .unwrap()
                    .rows
                    - 1,
            )
            .unwrap()
        };
        for name in [
            "rtl.files.path",
            "rtl.files.text",
            "rtl.include_dirs.path",
            "rtl.defines.name",
            "rtl.defines.value",
        ] {
            let mut b = chunk_of(&rtl, name);
            put_u32(&mut b, 0, n_str);
            let d = load_tampered(&rtl, name, b).unwrap_err();
            assert_eq!(d.code().as_str(), "DB0106", "{name}");
            assert!(d.message.contains(name), "{}", d.message);
        }
        // A define value of u32::MAX is the absent value and loads.
        let mut b = chunk_of(&rtl, "rtl.defines.value");
        put_u32(&mut b, 1, u32::MAX);
        assert!(load_tampered(&rtl, "rtl.defines.value", b).is_ok());
        // Two unit rows.
        let d = load_tampered(&rtl, "rtl.unit.kind", vec![0, 1]).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0106");
        // A define name that is not an identifier (point it at a file text).
        let mut b = chunk_of(&rtl, "rtl.defines.name");
        let text = chunk_of(&rtl, "rtl.files.text");
        let first_text = u32::from_le_bytes(text[0..4].try_into().unwrap());
        put_u32(&mut b, 0, first_text);
        let d = load_tampered(&rtl, "rtl.defines.name", b).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0106");
        // Two files with one path.
        let mut b = chunk_of(&rtl, "rtl.files.path");
        let p0 = u32::from_le_bytes(b[0..4].try_into().unwrap());
        put_u32(&mut b, 1, p0);
        let d = load_tampered(&rtl, "rtl.files.path", b).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("twice"), "{}", d.message);
    }

    #[test]
    fn rtl_load_compares_path_text_not_string_ids() {
        // The pool is not deduplicated: two strings hold the same path under two IDs.
        let mut rtl = Rtl::new(input()).unwrap();
        rtl.strings = Column::new();
        for t in ["", "a.sv", "a.sv", "module m; endmodule\n"] {
            rtl.strings.push(Arc::from(t));
        }
        rtl.files_kind = Column::new();
        rtl.files_library = Column::new();
        rtl.files_path = Column::new();
        rtl.files_text = Column::new();
        for (path, text) in [(1, 3), (2, 3)] {
            rtl.files_kind.push(FileKind::Source);
            rtl.files_library.push(0);
            rtl.files_path.push(path);
            rtl.files_text.push(text);
        }
        rtl.include_dirs_path = Column::new();
        rtl.defines_name = Column::new();
        rtl.defines_value = Column::new();
        let dir = tempfile::tempdir().unwrap();
        let w = write(
            &db_with(&rtl),
            CheckpointHash::root(b"t"),
            "t",
            FactSet::new(),
            &dir.path().join("a"),
        )
        .unwrap();
        let d = read_owned(&w.file, &reg()).map(|_| ()).unwrap_err();
        let d = Diagnostic::from(d);
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("twice"), "{}", d.message);
    }

    #[test]
    fn vhdl_rtl_round_trips_through_checkpoint_and_checks_library() {
        let bad = Rtl::new_vhdl(vec![(
            "1bad".to_owned(),
            "top.vhd".to_owned(),
            "entity top is end;".to_owned(),
        )])
        .unwrap_err();
        assert_eq!(bad[0].code(), VHDL_LIBRARY_NAME);

        let rtl = Rtl::new_vhdl(vec![
            (
                "NEORV32".to_owned(),
                "rtl/pkg.vhd".to_owned(),
                "package pkg is end;".to_owned(),
            ),
            (
                "work".to_owned(),
                "rtl/top.vhd".to_owned(),
                "entity top is end;".to_owned(),
            ),
        ])
        .unwrap();
        assert!(rtl.is_vhdl());
        assert_eq!(
            rtl.vhdl_sources(),
            vec![
                ("neorv32", "rtl/pkg.vhd", "package pkg is end;"),
                ("work", "rtl/top.vhd", "entity top is end;"),
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        let w = write(
            &db_with(&rtl),
            CheckpointHash::root(b"v"),
            "v",
            FactSet::new(),
            &dir.path().join("v"),
        )
        .unwrap();
        let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
        let snap = loaded.snapshot();
        let back = snap.design.ext::<Rtl>(&RTL).unwrap();
        assert!(rtl.content_eq(back));
        assert!(back.is_vhdl());
    }

    #[test]
    fn rtl_has_no_region_tags() {
        let rtl = Rtl::new(input()).unwrap();
        assert!(rtl.retag(DpRegionId::new(0), None).is_none());
        assert_eq!(rtl.dp_region_modules(DpRegionId::new(0)).len(), 0);
        assert_eq!(rtl.dp_region_tag_end(), 0);
    }
}
