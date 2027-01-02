//! The lib build entry points: hash the inputs, read them, import them and encode the
//! compiled library.

use std::path::{Path, PathBuf};

use craft_api::diag::{Diagnostic, Severity};
use craft_db::library::ArcInterner;
use craft_db::library::format::{self, Meta};
use craft_db::library::model::{
    DelayKind, DesignRules, InputDigest, InputRole, Library, Master, SourceUnits, Thresholds,
    WireLoads,
};
use craft_format::IO0002;

use crate::codes::{LB0165, LB0173};
use crate::ctx::Ctx;
use crate::fit::{FitKnobs, FitSummary};
use crate::techrc::TechRc;
use crate::{electrical, family, fit, merge, physical, power, units, vtclass};

/// One input file: its path as given (for diagnostics and metadata) and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    /// The path as given. It is not hashed.
    pub path: String,
    /// The file contents.
    pub bytes: Vec<u8>,
}

/// The inputs of a lib build from Liberty and LEF: one Liberty file (one corner), the
/// technology LEF and the cell LEF files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibInputs {
    /// The Liberty file.
    pub liberty: SourceFile,
    /// The technology LEF.
    pub tech_lef: SourceFile,
    /// The cell LEF files. Their order does not change the input hash or the library inputs.
    pub cell_lefs: Vec<SourceFile>,
}

/// The input files of a build: the Liberty files in order (none for a library from LEF alone),
/// the technology LEF and the cell LEF files.
struct Files<'a> {
    liberty: Vec<&'a SourceFile>,
    tech_lef: &'a SourceFile,
    cell_lefs: &'a [SourceFile],
}

impl<'a> Files<'a> {
    fn of(inputs: &'a LibInputs, more: &'a [SourceFile]) -> Self {
        Self {
            liberty: std::iter::once(&inputs.liberty).chain(more).collect(),
            tech_lef: &inputs.tech_lef,
            cell_lefs: &inputs.cell_lefs,
        }
    }
}

/// The result of a lib build.
#[derive(Debug, Clone, PartialEq)]
pub struct Built {
    /// The compiled library.
    pub library: Library,
    /// The input hash, also stored in `bytes`. It is the build cache key and includes the tool
    /// version. It is not the identity of the library.
    pub input_hash: [u8; 32],
    /// The identity of the library: the blake3 of its body, the same value as
    /// `library.digest()` and the `body_blake3` header field. It does not depend on the tool
    /// version, so identical output keeps the same identity.
    pub digest: [u8; 32],
    /// The `.sclib` bytes.
    pub bytes: Vec<u8>,
    /// How well the delay fits match their tables. It is also in the `LB0043` note.
    pub fit_summary: FitSummary,
    /// Warnings and notes, in input-file order, then the build's own.
    pub diags: Vec<Diagnostic>,
}

/// The cell LEF files in hash order: sorted by the blake3 of their bytes, so the order the
/// files are given in does not matter.
fn cell_lefs_by_digest<'a>(inputs: &Files<'a>) -> Vec<(&'a SourceFile, [u8; 32])> {
    let mut v: Vec<_> = inputs
        .cell_lefs
        .iter()
        .map(|f| (f, *blake3::hash(&f.bytes).as_bytes()))
        .collect();
    v.sort_by_key(|(_, d)| *d);
    v
}

/// Hashes the inputs in order: the Liberty files in the order given, technology LEF, cell LEFs sorted by digest, then the
/// fit knob bytes and the tool build id. This is the build cache key.
fn hash(
    inputs: &Files<'_>,
    included: &[craft_liberty::OpenedFile],
    knobs: &FitKnobs,
    rc: &TechRc,
    tool_version: &str,
) -> [u8; 32] {
    let mut list: Vec<(InputRole, &[u8])> = inputs
        .liberty
        .iter()
        .map(|f| (InputRole::Liberty, f.bytes.as_slice()))
        .collect();
    // The files of `include_file` statements, in the order they were opened.
    list.extend(
        included
            .iter()
            .map(|f| (InputRole::Liberty, f.bytes.as_slice())),
    );
    list.push((InputRole::TechLef, &inputs.tech_lef.bytes));
    list.extend(
        cell_lefs_by_digest(inputs)
            .into_iter()
            .map(|(f, _)| (InputRole::CellLef, f.bytes.as_slice())),
    );
    let mut extra = knobs.canonical_bytes();
    extra.extend(rc.canonical_bytes());
    format::input_hash(&list, &extra, tool_version)
}

/// Collects the diagnostics of a read into `all` and returns the value when the read
/// succeeded.
fn take<T>(r: craft_format::ReadResult<T>, all: &mut Vec<Diagnostic>) -> Option<T> {
    let (v, diags) = match r {
        Ok((v, diags)) => (Some(v), diags),
        Err(diags) => (None, diags),
    };
    all.extend(diags);
    v
}

/// The identity and count of a reader warning or note, from its payload. Every one has
/// them (`craft_format::coverage::Tally` writes them).
fn identity(d: &Diagnostic) -> Option<(String, String, String, u64)> {
    let text = |k: &str| d.payload.get(k)?.as_str().map(str::to_owned);
    Some((
        text("context")?,
        text("construct")?,
        text("note").unwrap_or_default(),
        d.payload.get("count")?.as_u64()?,
    ))
}

/// Folds the reader warnings and notes of all files: one diagnostic per code, context and
/// construct, with the counts added and the first span kept. Errors stay as they are, in
/// order.
fn fold_reader(diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    struct Folded {
        at: usize,
        context: String,
        construct: String,
        note: String,
        count: u64,
        own: u64,
    }
    let mut out: Vec<Diagnostic> = Vec::new();
    let mut folded: Vec<Folded> = Vec::new();
    for d in diags {
        if d.severity() == Severity::Error {
            out.push(d);
            continue;
        }
        let Some((context, construct, note, count)) = identity(&d) else {
            debug_assert!(false, "reader diagnostic without payload identity: {d:?}");
            out.push(d);
            continue;
        };
        let hit = folded.iter_mut().find(|f| {
            f.context == context && f.construct == construct && out[f.at].code() == d.code()
        });
        if let Some(f) = hit {
            f.count += count;
        } else {
            folded.push(Folded {
                at: out.len(),
                context,
                construct,
                note,
                count,
                own: count,
            });
            out.push(d);
        }
    }
    // A diagnostic that no other file added to keeps its message (a folded reader note
    // without a `note` field, such as `LEF0011`, has its own text).
    for f in folded.into_iter().filter(|f| f.count != f.own) {
        out[f.at].message =
            craft_format::coverage::ignored_message(&f.construct, &f.context, f.count, &f.note);
        out[f.at].payload = serde_json::json!({
            "count": f.count,
            "context": f.context,
            "construct": f.construct,
            "note": f.note,
        });
    }
    out
}

/// Builds a compiled library from Liberty and LEF input with the default fit knobs.
///
/// # Errors
///
/// See [`build_with`].
pub fn build(inputs: &LibInputs, tool_version: &str) -> Result<Built, Vec<Diagnostic>> {
    build_with(inputs, &FitKnobs::default(), tool_version)
}

/// Builds a compiled library from Liberty and LEF input.
///
/// The input hash is the build cache key. It covers the input bytes in the order Liberty,
/// technology LEF, cell LEFs sorted by digest, then the fit knobs and `tool_version`. The
/// format version is 1 and the format is not stable, so there is no manual algorithm
/// version: callers pass a build id (crate version, git commit and whether the tree is dirty)
/// and any code change gives a new hash. Paths only go to the metadata block.
///
/// The identity of the library is [`Built::digest`], the hash of the body. Two builds with
/// different `tool_version` and identical output have different input hashes and the same
/// digest.
///
/// # Errors
///
/// Returns every diagnostic when any of them is an error: a reader error, a fit knob out of
/// range, a lib build error or an `.sclib` encoding error.
pub fn build_with(
    inputs: &LibInputs,
    knobs: &FitKnobs,
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    build_multi(inputs, &[], knobs, tool_version)
}

/// Builds one compiled library from several Liberty files of one corner: `inputs.liberty` and
/// then `more`, in that order (a kit that ships its cells in groups, such as ASAP7). Each file
/// is read on its own and its cells are applied to the masters with its own units and
/// thresholds (the units convert its numbers to ps, fF and nW; its cells keep its library
/// thresholds as pin overrides when they differ from those of the first file), and a cell in
/// two files is `LB0005`. The wire-load models of the files are joined in file order. The
/// library name is the names of the files joined by `+`.
/// With `more` empty it is [`build_with`], with the same input hash and the same library.
///
/// # Errors
///
/// See [`build_with`].
pub fn build_multi(
    inputs: &LibInputs,
    more: &[SourceFile],
    knobs: &FitKnobs,
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    build_multi_rc(inputs, more, knobs, &TechRc::default(), tool_version)
}

/// [`build_multi`] with the wire RC of the layers as a parameter, for a technology LEF that
/// has none (see [`TechRc`]). The parameter is stored in the layers of the library and the
/// input hash covers it. An empty parameter gives the hash and the library of
/// [`build_multi`].
///
/// # Errors
///
/// As [`build_with`], and `LB0075` for a layer the LEF lacks, `LB0077` for a value out of
/// range, `LB0078` for a layer given twice.
pub fn build_multi_rc(
    inputs: &LibInputs,
    more: &[SourceFile],
    knobs: &FitKnobs,
    rc: &TechRc,
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    build_multi_vt(inputs, more, knobs, rc, &[], tool_version)
}

/// [`build_multi_rc`] with the declared Vt class of each Liberty file: none, or one label for
/// each file in the order of `inputs.liberty` then `more` (`LB0158` otherwise). Every cell of a
/// file gets its label in `Master::vt_class`; a label that disagrees with the implant layers of
/// the cell LEF obstructions is `LB0159`. The labels are covered by the input hash; with none
/// the hash and the library are those of [`build_multi_rc`].
///
/// # Errors
///
/// As [`build_multi_rc`], and `LB0158`, `LB0159`.
pub fn build_multi_vt(
    inputs: &LibInputs,
    more: &[SourceFile],
    knobs: &FitKnobs,
    rc: &TechRc,
    vt_classes: &[String],
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    build_core(
        &Files::of(inputs, more),
        knobs,
        rc,
        vt_classes,
        tool_version,
        None,
    )
}

/// [`build_multi_vt`] with a resolver for the `include_file` statements of the Liberty files.
/// Without one (the files are bytes), `include_file` is `LIB0022`. The files the resolver
/// opened are inputs: the input hash and the library inputs cover them, after the Liberty
/// files, in the order they were opened.
#[allow(clippy::too_many_lines, reason = "the steps of one build")]
fn build_core(
    inputs: &Files<'_>,
    knobs: &FitKnobs,
    rc: &TechRc,
    vt: &[String],
    tool_version: &str,
    mut includes: Option<&mut craft_liberty::FolderIncludes>,
) -> Result<Built, Vec<Diagnostic>> {
    let mut ctx = Ctx::new();
    let knobs_ok = knobs.check(&mut ctx);
    if !rc.check(&mut ctx) || !knobs_ok {
        return Err(ctx.finish());
    }
    if !vtclass::check_labels(vt, inputs.liberty.len(), &mut ctx) {
        return Err(ctx.finish());
    }

    let lib_files = &inputs.liberty;
    let libertys: Vec<_> = lib_files
        .iter()
        .map(|f| match includes.as_deref_mut() {
            Some(inc) => craft_liberty::read_with(&f.bytes, &f.path, inc),
            None => craft_liberty::read(&f.bytes, &f.path),
        })
        .collect();
    let opened: &[craft_liberty::OpenedFile] = includes.as_deref().map_or(&[], |i| i.opened());
    let input_hash = with_vt(hash(inputs, opened, knobs, rc, tool_version), vt);
    let tech = craft_lef::read(&inputs.tech_lef.bytes, &inputs.tech_lef.path);
    let cells: Vec<_> = inputs
        .cell_lefs
        .iter()
        .map(|f| craft_lef::read(&f.bytes, &f.path))
        .collect();

    // Reader diagnostics, in input-file order. Any reader error ends the build here.
    let mut reader = Vec::new();
    let libertys: Vec<_> = libertys.into_iter().map(|r| take(r, &mut reader)).collect();
    let tech = take(tech, &mut reader);
    let cells: Vec<_> = cells.into_iter().map(|r| take(r, &mut reader)).collect();
    for d in fold_reader(reader) {
        ctx.push(d);
    }
    let Some(tech) = tech else {
        return Err(ctx.finish());
    };
    if libertys.iter().any(Option::is_none) {
        return Err(ctx.finish());
    }
    let libertys: Vec<_> = libertys.into_iter().flatten().collect();
    // A span of the model of a file with includes is in the offsets of the main file and the
    // included files together; the collector turns it into a file and a span in it.
    for (f, l) in lib_files.iter().zip(&libertys) {
        ctx.sources(&f.path, &l.includes);
    }
    if cells.iter().any(Option::is_none) {
        return Err(ctx.finish());
    }
    let mut cells: Vec<_> = cells.into_iter().flatten().collect();
    let mut libertys = libertys;
    let orders: Vec<Vec<crate::bus::BusOrder>> = lib_files
        .iter()
        .zip(&mut libertys)
        .map(|(f, l)| crate::bus::expand_in_place(l, &f.path, &mut ctx))
        .collect();

    // The cell LEF files in the order of the blake3 of their bytes, like the input hash: the
    // order the files are given in changes neither the sites nor which copy of a repeated name
    // is kept.
    let mut order: Vec<(usize, [u8; 32])> = inputs
        .cell_lefs
        .iter()
        .enumerate()
        .map(|(i, f)| (i, *blake3::hash(&f.bytes).as_bytes()))
        .collect();
    order.sort_by_key(|&(_, d)| d);
    let order: Vec<usize> = order.into_iter().map(|(i, _)| i).collect();
    // A cell whose Liberty and LEF pin names differ is left out of both views before any step
    // reads them (`LB0174`), in place: no model is copied.
    let left_out = {
        let libs: Vec<(&str, &craft_liberty::Library)> = lib_files
            .iter()
            .map(|f| f.path.as_str())
            .zip(&libertys)
            .collect();
        let lefs: Vec<(&str, &craft_lef::Lef)> = order
            .iter()
            .map(|&i| (inputs.cell_lefs[i].path.as_str(), &cells[i]))
            .collect();
        merge::mismatched_cells(&libs, &lefs, &mut ctx)
    };
    if !left_out.is_empty() {
        merge::remove_cells(&mut libertys, &mut cells, &left_out);
    }
    let libs: Vec<(&str, &craft_liberty::Library)> = lib_files
        .iter()
        .map(|f| f.path.as_str())
        .zip(&libertys)
        .collect();
    let lefs: Vec<(&str, &craft_lef::Lef)> = order
        .iter()
        .map(|&i| (inputs.cell_lefs[i].path.as_str(), &cells[i]))
        .collect();

    let library = import(
        &libs,
        &tech,
        &inputs.tech_lef.path,
        &lefs,
        knobs,
        (rc, vt, &orders),
        &mut ctx,
    )
    .map(|(mut library, summary)| {
        library.inputs = digests(inputs, opened);
        (library, summary)
    });
    let Some((library, fit_summary)) = library else {
        return Err(ctx.finish());
    };
    vtclass::check_against_implants(&library.masters, &library.layers, &mut ctx);
    if ctx.has_errors() {
        return Err(ctx.finish());
    }

    let meta = Meta {
        tool_version: tool_version.to_owned(),
        input_paths: lib_files
            .iter()
            .copied()
            .map(|f| f.path.clone())
            .chain(opened.iter().map(|f| f.path.clone()))
            .chain(std::iter::once(inputs.tech_lef.path.clone()))
            .chain(inputs.cell_lefs.iter().map(|f| f.path.clone()))
            .collect(),
    };
    // `encode` validates once; the body digest is the header field `body_blake3`, so it needs
    // no second validation and no second serialisation (`Library::digest` gives the same bytes).
    let bytes = match format::encode(&library, input_hash, &meta) {
        Ok(b) => b,
        Err(e) => {
            ctx.push(e.into());
            return Err(ctx.finish());
        }
    };
    let digest = match format::body_digest(bytes.as_slice()) {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => {
            ctx.push(e.into());
            return Err(ctx.finish());
        }
        Err(e) => unreachable!("reading a slice does not fail: {e}"),
    };
    let diags = ctx.finish();
    if diags.iter().any(|d| d.severity() == Severity::Error) {
        return Err(diags);
    }
    Ok(Built {
        library,
        input_hash,
        digest,
        bytes,
        fit_summary,
        diags,
    })
}

/// The input hash with the declared Vt classes: with none it is `base`.
fn with_vt(base: [u8; 32], vt: &[String]) -> [u8; 32] {
    if vt.is_empty() {
        return base;
    }
    let mut h = blake3::Hasher::new();
    h.update(&base);
    h.update(b"vt_classes");
    for l in vt {
        h.update(&(l.len() as u64).to_le_bytes());
        h.update(l.as_bytes());
    }
    *h.finalize().as_bytes()
}

fn digests(inputs: &Files<'_>, included: &[craft_liberty::OpenedFile]) -> Vec<InputDigest> {
    let one = |role, bytes: &[u8]| InputDigest {
        role,
        blake3: *blake3::hash(bytes).as_bytes(),
    };
    let mut out: Vec<InputDigest> = inputs
        .liberty
        .iter()
        .map(|f| one(InputRole::Liberty, &f.bytes))
        .collect();
    out.extend(included.iter().map(|f| one(InputRole::Liberty, &f.bytes)));
    out.push(one(InputRole::TechLef, &inputs.tech_lef.bytes));
    out.extend(
        cell_lefs_by_digest(inputs)
            .into_iter()
            .map(|(_, blake3)| InputDigest {
                role: InputRole::CellLef,
                blake3,
            }),
    );
    out
}

/// A VIA or VIARULE of a cell LEF is not stored: the library takes its vias from the technology LEF.
fn note_cell_lef_vias(lefs: &[(&str, &craft_lef::Lef)], ctx: &mut Ctx) {
    for (path, lef) in lefs {
        for (n, kind) in [(lef.vias.len(), "VIA"), (lef.via_rules.len(), "VIARULE")] {
            for _ in 0..n {
                ctx.fold(
                    crate::codes::LB0069,
                    kind,
                    &format!("a {kind} of a cell LEF is not stored; the library takes its vias from the technology LEF"),
                    Some(craft_format::Span { start: 0, end: 0 }.loc(path)),
                );
            }
        }
    }
}

/// The name of a library from LEF files alone, which have no library name.
const LEF_ONLY_NAME: &str = "lef_only";

/// The `library` names of the files joined by `+`, or [`LEF_ONLY_NAME`] without a file.
fn joined_name(libs: &[(&str, &craft_liberty::Library)]) -> String {
    if libs.is_empty() {
        return LEF_ONLY_NAME.to_owned();
    }
    let names: Vec<_> = libs.iter().map(|(_, l)| l.name.as_str()).collect();
    names.join("+")
}

/// Notes (`LB0079`) that the default limits of a further file differ from those of the first.
fn note_file_defaults(lib: &craft_liberty::Library, path: &str, lib_path: &str, ctx: &mut Ctx) {
    ctx.emit(
        crate::codes::LB0079,
        format!(
            "{path}: the default design-rule limits differ from those of {lib_path}; \
             its pins that set no limit take the defaults of {path}"
        ),
        Some(lib.span.loc(path)),
    );
}

/// What the Liberty files give a library besides the data of its cells.
struct LibertyData {
    delay: DelayKind,
    thresholds: Thresholds,
    design_rules: DesignRules,
    wire_loads: WireLoads,
    nom_voltage_v: Option<f64>,
    source_units: Option<SourceUnits>,
}

impl LibertyData {
    /// The values of a library without a Liberty file.
    fn none() -> Self {
        Self {
            delay: DelayKind::None,
            thresholds: Thresholds::default(),
            design_rules: DesignRules::default(),
            wire_loads: WireLoads::default(),
            nom_voltage_v: None,
            source_units: None,
        }
    }
}

/// Applies the cells of the Liberty files `libs` to the masters, each file with its own units
/// and thresholds, and returns the data of the library. `first` is the first of them.
fn liberty_data(
    first: (&str, &craft_liberty::Library),
    libs: &[(&str, &craft_liberty::Library)],
    vt: &[String],
    masters: &mut [Master],
    ctx: &mut Ctx,
) -> Option<LibertyData> {
    let (lib_path, liberty) = first;
    let u = units::from_liberty(liberty, lib_path, ctx)?;
    let thresholds = units::thresholds(liberty, lib_path, ctx)?;
    let design_rules = electrical::design_rules(liberty, lib_path, u, &thresholds, ctx);
    let mut wire_loads = electrical::JoinedWireLoads::new(liberty, lib_path, u, ctx);
    let mut nom_voltage_v: Option<f64> = None;
    for (i, &(path, lib)) in libs.iter().enumerate() {
        let (lu, lt) = if i == 0 {
            (u, thresholds)
        } else {
            let lu = units::from_liberty(lib, path, ctx)?;
            let lt = units::thresholds(lib, path, ctx)?;
            if let Some(what) = units::conversion(u, thresholds, lu, lt) {
                ctx.emit(
                    crate::codes::LB0157,
                    format!("{path}: converted to the units and thresholds of {lib_path}: {what}"),
                    Some(lib.span.loc(path)),
                );
            }
            (lu, lt)
        };
        electrical::apply(lib, path, lu, &lt, masters, ctx);
        vtclass::apply(vt.get(i), lib, masters);
        if i > 0 {
            units::pin_overrides(lib, &lt, &thresholds, masters);
        }
        power::file(lib, path, lib_path, lu, &mut nom_voltage_v, masters, ctx);
        crate::lowpower::apply(lib, path, masters, ctx);
        if i > 0 {
            wire_loads.add(lib, path, lu, ctx);
            let file_rules = electrical::design_rules(lib, path, lu, &lt, ctx);
            if electrical::file_defaults(lib, &file_rules, &design_rules, masters) {
                note_file_defaults(lib, path, lib_path, ctx);
            }
        }
    }
    Some(LibertyData {
        delay: DelayKind::Liberty,
        thresholds,
        design_rules,
        wire_loads: wire_loads.loads,
        nom_voltage_v,
        source_units: Some(units::source_units(u)?),
    })
}

/// Runs the import steps on read files. `None` when a step cannot continue. The Liberty files
/// are expanded (`bus::expand_in_place`) and `orders` are their bus orders.
fn import(
    libs: &[(&str, &craft_liberty::Library)],
    tech_lef: &craft_lef::Lef,
    tech_path: &str,
    lefs: &[(&str, &craft_lef::Lef)],
    knobs: &FitKnobs,
    (rc, vt, orders): (&TechRc, &[String], &[Vec<crate::bus::BusOrder>]),
    ctx: &mut Ctx,
) -> Option<(Library, FitSummary)> {
    let (dbu, grid, mut layers, mut sites) = physical::tech_with(tech_lef, tech_path, rc, ctx)?;
    rc.apply(&mut layers, ctx);
    if rc.model.is_some() {
        crate::rc_model::clear(&mut layers, ctx);
    }
    let rcx_rules = rc.rcx_tables(&layers, ctx);
    if rc.rcx.is_some() && rcx_rules.is_none() {
        return None;
    }
    physical::cell_sites(lefs, dbu, &mut sites, ctx);
    let mut route = crate::route::route(tech_lef, tech_path, dbu, &layers, ctx);
    let rc_model = match &rc.model {
        Some(m) => {
            m.temperatures(libs, ctx);
            Some(m.apply(&mut layers, &mut route, f64::from(dbu.get()), ctx)?)
        }
        None => None,
    };
    note_cell_lef_vias(lefs, ctx);
    let (mut masters, router_only) = physical::masters_of(lefs, dbu, &layers, &sites, ctx);
    let fixed_mask = crate::masks::fixed_mask(tech_lef, lefs);
    let mask_shift = crate::masks::library_shifts((tech_path, tech_lef), lefs, &layers, ctx);
    crate::masks::unmasked(lefs, fixed_mask, &mask_shift, &layers, ctx);
    merge::check(libs, lefs, ctx);
    let extra = craft_db::library::LibraryExtra {
        wrong_way_widths: physical::wrong_way_widths(tech_lef, tech_path, dbu, &layers, ctx),
        // The cells are in the order of their names from here on.
        router_only: router_only_of(&masters, router_only),
    };
    let from_liberty = if let Some(&first) = libs.first() {
        liberty_data(first, libs, vt, &mut masters, ctx)?
    } else {
        ctx.emit(
            LB0173,
            "the library is built from LEF alone: its cells have no delay, power, function or capacitance"
                .to_owned(),
            None,
        );
        LibertyData::none()
    };
    for orders in orders {
        crate::bus::attach(orders, &mut masters);
    }
    crate::pads::apply(libs, &mut masters, ctx)?;
    let (operating_conditions, default_operating_conditions) = crate::lowpower::library(libs, ctx);
    let mut library = Library {
        route,
        name: joined_name(libs),
        dbu_per_micron: dbu.get(),
        manufacturing_grid: grid,
        delay: from_liberty.delay,
        ref_slew: None,
        thresholds: from_liberty.thresholds,
        design_rules: from_liberty.design_rules,
        wire_loads: from_liberty.wire_loads,
        nom_voltage_v: from_liberty.nom_voltage_v,
        operating_conditions,
        default_operating_conditions,
        source_units: from_liberty.source_units,
        inputs: Vec::new(),
        layers,
        sites,
        masters,
        families: Vec::new(),
        footprints: Vec::new(),
        fixed_mask,
        mask_shift,
        rcx_rules,
        rc_model,
        extra,
    };
    crate::masks::rules(&library, tech_lef, tech_path, ctx);
    let fit_summary = fit::apply(&mut library, knobs, ctx);
    // Arcs with equal tables and fits keep one record each.
    ArcInterner::new().share(&mut library);
    let (families, footprints, skipped) = family::assign(&mut library.masters);
    family::report(&library.masters, &skipped, ctx);
    library.families = families;
    library.footprints = footprints;
    Some((library, fit_summary))
}

/// The obstructions for the router only, by the place of their cell in `masters`.
fn router_only_of(
    masters: &[Master],
    by_name: Vec<(String, Vec<u32>)>,
) -> Vec<(craft_core::id::LibCellId, Vec<u32>)> {
    let place = |name: &String| masters.binary_search_by(|m| m.name.cmp(name)).ok();
    let mut out: Vec<_> = by_name
        .into_iter()
        .filter_map(|(name, list)| {
            let i = u32::try_from(place(&name)?).ok()?;
            Some((craft_core::id::LibCellId::new(i), list))
        })
        .collect();
    out.sort_unstable();
    out
}

fn io_error(path: &Path, what: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(IO0002, format!("cannot {what} {}: {e}", path.display()))
}

fn source(path: &Path) -> Result<SourceFile, Diagnostic> {
    let raw = std::fs::read(path).map_err(|e| io_error(path, "read", &e))?;
    let bytes = sc_io::gzip::decoded(raw, sc_io::gzip::LIMIT_U32).map_err(|e| {
        Diagnostic::new(LB0165, format!("cannot decompress {}: {e}", path.display()))
    })?;
    Ok(SourceFile {
        path: path.display().to_string(),
        bytes,
    })
}

/// Reads the files, builds the compiled library with `knobs` and writes it to `out`.
///
/// # Errors
///
/// `IO0002` for a file that cannot be read or written (every unreadable input is reported),
/// otherwise the diagnostics of [`build`].
pub fn build_files(
    liberty: &Path,
    tech_lef: &Path,
    cell_lefs: &[PathBuf],
    out: &Path,
    knobs: &FitKnobs,
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    build_files_multi(
        &[liberty.to_path_buf()],
        tech_lef,
        cell_lefs,
        out,
        knobs,
        &TechRc::default(),
        &[],
        tool_version,
    )
}

/// [`build_files`] with any number of Liberty files of one corner, in order (see
/// [`build_multi`]). With none the library is built from LEF alone: its masters have the size,
/// site, pins and shapes of the LEF macros and no delay, power or function
/// ([`DelayKind::None`], note `LB0173`).
///
/// An `include_file` statement of a Liberty file names a file in the folder of the including
/// file; the file must lie inside the folder of one of the Liberty files given (links are
/// resolved first). The files read this way are inputs: the input hash and the library
/// inputs cover them.
///
/// # Errors
///
/// As [`build_files`].
#[allow(
    clippy::too_many_arguments,
    reason = "files, output, the fit knobs, the wire RC and the tool version"
)]
pub fn build_files_multi(
    liberty: &[PathBuf],
    tech_lef: &Path,
    cell_lefs: &[PathBuf],
    out: &Path,
    knobs: &FitKnobs,
    rc: &TechRc,
    vt_classes: &[String],
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    let liberty_paths = liberty;
    let mut errors = Vec::new();
    let mut read = |p: &Path| match source(p) {
        Ok(s) => Some(s),
        Err(d) => {
            errors.push(d);
            None
        }
    };
    let liberty: Vec<Option<SourceFile>> = liberty.iter().map(|p| read(p)).collect();
    let tech_lef = read(tech_lef);
    let cell_lefs: Vec<Option<SourceFile>> = cell_lefs.iter().map(|p| read(p)).collect();
    let (Some(tech_lef), true) = (tech_lef, errors.is_empty()) else {
        return Err(errors);
    };
    let cell_lefs: Vec<SourceFile> = cell_lefs.into_iter().flatten().collect();
    let inputs = Files {
        liberty: liberty.iter().flatten().collect(),
        tech_lef: &tech_lef,
        cell_lefs: &cell_lefs,
    };
    let mut folders: Vec<&Path> = liberty_paths.iter().map(PathBuf::as_path).collect();
    folders.dedup();
    let mut includes = craft_liberty::FolderIncludes::new(&folders);
    let built = build_core(
        &inputs,
        knobs,
        rc,
        vt_classes,
        tool_version,
        Some(&mut includes),
    )?;
    format::write_file(out, &built.bytes).map_err(|e| vec![io_error(out, "write", &e)])?;
    Ok(built)
}

#[cfg(test)]
mod tests {
    use craft_api::diag::Code;

    use super::*;

    fn reader_note(code: &'static str, count: u64) -> Diagnostic {
        Diagnostic::new(Code::note(code), "w").with_payload(serde_json::json!({
            "count": count, "context": "c", "construct": "k", "note": ""
        }))
    }

    fn dummy_inputs() -> LibInputs {
        let f = |b: &[u8]| SourceFile {
            path: "x".into(),
            bytes: b.to_vec(),
        };
        LibInputs {
            liberty: f(b"lib"),
            tech_lef: f(b"tech"),
            cell_lefs: vec![f(b"cell")],
        }
    }

    #[test]
    fn knobs_change_input_hash() {
        let i = dummy_inputs();
        let base = hash(
            &Files::of(&i, &[]),
            &[],
            &FitKnobs::default(),
            &TechRc::default(),
            "v",
        );
        assert_eq!(
            base,
            hash(
                &Files::of(&i, &[]),
                &[],
                &FitKnobs::default(),
                &TechRc::default(),
                "v"
            )
        );
        assert_ne!(
            base,
            hash(
                &Files::of(&i, &[]),
                &[],
                &FitKnobs::default(),
                &TechRc::default(),
                "w"
            )
        );
        for k in [
            FitKnobs {
                slew_hi: 9.0,
                ..FitKnobs::default()
            },
            FitKnobs {
                log_term: false,
                ..FitKnobs::default()
            },
        ] {
            assert_ne!(
                base,
                hash(&Files::of(&i, &[]), &[], &k, &TechRc::default(), "v"),
                "{k:?}"
            );
        }
    }

    #[test]
    fn cell_lef_order_does_not_change_the_hash() {
        let mut i = dummy_inputs();
        i.cell_lefs.push(SourceFile {
            path: "y".into(),
            bytes: b"cell two".to_vec(),
        });
        let base = hash(
            &Files::of(&i, &[]),
            &[],
            &FitKnobs::default(),
            &TechRc::default(),
            "v",
        );
        let mut swapped = i.clone();
        swapped.cell_lefs.reverse();
        assert_eq!(
            base,
            hash(
                &Files::of(&swapped, &[]),
                &[],
                &FitKnobs::default(),
                &TechRc::default(),
                "v"
            )
        );
        assert_eq!(
            digests(&Files::of(&i, &[]), &[]),
            digests(&Files::of(&swapped, &[]), &[])
        );
        let mut other = i.clone();
        other.cell_lefs[1].bytes = b"cell three".to_vec();
        assert_ne!(
            base,
            hash(
                &Files::of(&other, &[]),
                &[],
                &FitKnobs::default(),
                &TechRc::default(),
                "v"
            )
        );
    }

    #[test]
    fn bad_knobs_stop_the_build() {
        let k = FitKnobs {
            slew_samples: 0,
            ..FitKnobs::default()
        };
        let e = build_with(&dummy_inputs(), &k, "t").unwrap_err();
        assert_eq!(e[0].code().as_str(), "LB0030");
    }

    #[test]
    fn fold_sums_by_payload() {
        let out = fold_reader(vec![
            reader_note("LEF0003", 2),
            reader_note("LIB0005", 1),
            reader_note("LEF0003", 3),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].severity(), Severity::Note);
        assert_eq!(out[0].payload["count"], 5);
        assert_eq!(out[0].message, "ignored `k` in `c` (5 times)");
        assert_eq!(out[1].payload["count"], 1);
    }

    #[test]
    #[should_panic(expected = "without payload identity")]
    fn warning_without_identity_is_a_bug() {
        let d = Diagnostic::new(Code::note("LEF0003"), "w");
        let _ = fold_reader(vec![d]);
    }

    /// A folder of one library: `main.lib` includes `cells.lib`; a tech LEF and a cell LEF.
    struct Folder {
        dir: PathBuf,
    }

    impl Folder {
        fn new(tag: &str) -> Folder {
            let dir =
                std::env::temp_dir().join(format!("sc-libbuild-inc-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let f = Folder { dir };
            f.write("t.tlef", crate::physical::tests::TECH);
            f.write(
                "inv.lef",
                "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n",
            );
            f
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.dir.join(name), text).unwrap();
        }

        fn lib(include: &str) -> String {
            format!(
                "library (t) {{ time_unit : \"1ns\"; capacitive_load_unit (1.0, pf); delay_model : table_lookup; include_file ({include}); }}"
            )
        }

        fn build(&self) -> Result<Built, Vec<Diagnostic>> {
            build_files(
                &self.dir.join("main.lib"),
                &self.dir.join("t.tlef"),
                &[self.dir.join("inv.lef")],
                &self.dir.join("out.sclib"),
                &FitKnobs::default(),
                "t",
            )
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const INV_CELL: &str = "cell (inv) { area : 1.0; pin (A) { direction : input; capacitance : 0.1; } pin (Y) { direction : output; function : \"!A\"; } }";

    #[test]
    fn an_included_cell_is_built_and_its_file_is_an_input() {
        let f = Folder::new("ok");
        f.write("main.lib", &Folder::lib("cells.lib"));
        f.write("cells.lib", INV_CELL);
        let built = f.build().unwrap();
        assert!(built.library.masters.iter().any(|m| m.name == "inv"));
        // The main file, the included file, the technology LEF and the cell LEF.
        assert_eq!(built.library.inputs.len(), 4);
        let again = f.build().unwrap();
        assert_eq!(built.input_hash, again.input_hash);
        // A change of the included file changes the input hash.
        f.write("cells.lib", &INV_CELL.replace("0.1", "0.2"));
        let changed = f.build().unwrap();
        assert_ne!(built.input_hash, changed.input_hash);
        assert_ne!(built.digest, changed.digest);
    }

    #[test]
    fn a_diagnostic_about_an_included_cell_names_the_included_file() {
        let f = Folder::new("loc");
        f.write("main.lib", &Folder::lib("cells.lib"));
        let cells = format!(
            "\n\n/* a comment that moves the cell */\ncell (noarea) {{ pin (A) {{ direction : input; capacitance : 0.1; }} }}\n{INV_CELL}"
        );
        f.write("cells.lib", &cells);
        // The cell has no LEF macro: an error of the build about a cell of the included file.
        let diags = f.build().unwrap_err();
        let d = diags
            .iter()
            .find(|d| d.code().as_str() == "LB0003")
            .unwrap_or_else(|| panic!("{diags:?}"));
        assert_eq!(d.message, "Liberty cell `noarea` has no LEF macro");
        let [craft_api::diag::Location::Span { file, start, end }] = &d.locations[..] else {
            panic!("{:?}", d.locations)
        };
        assert!(file.ends_with("cells.lib"), "{file}");
        assert_eq!(
            cells[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
                .split('{')
                .next()
                .unwrap(),
            "cell (noarea) "
        );
    }

    fn include_error(f: &Folder, name: &str) -> String {
        f.write("main.lib", &Folder::lib(name));
        let e = f.build().unwrap_err();
        let d = e
            .iter()
            .find(|d| d.code().as_str() == "LIB0019")
            .unwrap_or_else(|| panic!("{e:?}"));
        d.message.clone()
    }

    #[test]
    fn an_include_with_a_path_is_refused() {
        let f = Folder::new("path");
        std::fs::create_dir_all(f.dir.join("sub")).unwrap();
        f.write("sub/x.lib", INV_CELL);
        f.write("../sc-libbuild-outside.lib", INV_CELL);
        for name in [
            "sub/x.lib",
            "../sc-libbuild-outside.lib",
            "./x.lib",
            "/etc/hostname",
        ] {
            let m = include_error(&f, name);
            assert!(
                m.contains("only a file name is allowed, no path"),
                "{name}: {m}"
            );
        }
        let _ = std::fs::remove_file(f.dir.join("../sc-libbuild-outside.lib"));
    }

    #[test]
    fn a_missing_include_names_the_file_and_the_reason() {
        let f = Folder::new("missing");
        let m = include_error(&f, "gone.lib");
        assert!(
            m.starts_with("cannot open include file `gone.lib` of `"),
            "{m}"
        );
        assert!(m.contains("No such file"), "{m}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folders_is_refused() {
        let f = Folder::new("link");
        let outside = std::env::temp_dir().join(format!(
            "sc-libbuild-inc-{}-link-out.lib",
            std::process::id()
        ));
        std::fs::write(&outside, INV_CELL).unwrap();
        std::os::unix::fs::symlink(&outside, f.dir.join("linked.lib")).unwrap();
        let m = include_error(&f, "linked.lib");
        assert!(
            m.contains("the file is outside the folders of the Liberty files"),
            "{m}"
        );
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn an_include_that_includes_is_lib0026() {
        let f = Folder::new("cycle");
        f.write("main.lib", &Folder::lib("a.lib"));
        f.write("a.lib", "include_file (b.lib);");
        f.write("b.lib", "include_file (a.lib);");
        let e = f.build().unwrap_err();
        let d = e.iter().find(|d| d.code().as_str() == "LIB0026").unwrap();
        assert!(
            d.message.contains("an included file cannot include a file"),
            "{}",
            d.message
        );
    }

    #[test]
    fn a_main_file_that_includes_itself_is_a_cycle_and_not_an_input() {
        let f = Folder::new("self");
        f.write("main.lib", &Folder::lib("main.lib"));
        let e = f.build().unwrap_err();
        assert!(e.iter().any(|d| d.code().as_str() == "LIB0020"), "{e:?}");
    }

    #[test]
    fn bytes_without_a_resolver_refuse_include_file() {
        let mut i = dummy_inputs();
        i.liberty.bytes =
            b"library (t) { delay_model : table_lookup; include_file (x.lib); }".to_vec();
        let e = build(&i, "t").unwrap_err();
        assert!(e.iter().any(|d| d.code().as_str() == "LIB0022"), "{e:?}");
    }
}
