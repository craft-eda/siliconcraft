//! `io.read_def`, `io.read_placed_def` and `io.write_def`: DEF floorplans and placements.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_format::IO0002;
use craft_kernel::Ctx;
use craft_mmap::Mapped;
use sc_def::{self as def, Version};
use sc_dft::ScanRecord;
use sc_dft::codes::MUX_NOT_LINKED;
use sc_floorplan::pdn::data::SupplyUse;
use sc_io::codes::DEF0150;
use sc_io::def::{self as def_io, LoadOptions, Mode};
use sc_io::gzip;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use craft_kernel::fail;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ReadDefCmd { placed: false }));
    reg.add(Box::new(ReadDefCmd { placed: true }));
    reg.add(Box::new(WriteDefCmd));
}

/// The parameters of `io.read_def` and `io.read_placed_def`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadDefParams {
    /// The DEF file.
    pub def: String,
    /// What to do when a net of the file has other connections than the netlist net of its
    /// name (annotate mode). `error` (default) fails with `DEF0104`; `file` takes the
    /// connections of the file and warns with `DEF0144`.
    #[serde(default)]
    pub net_conflict: NetConflict,
    /// What to do with a `ROW` that names a site the library set does not have. `error`
    /// (default) fails with `DEF0108`; `skip` reads the file without such rows and notes their
    /// count per site with `DEF0146`. The design may then have no row.
    #[serde(default)]
    pub unknown_site: UnknownSite,
}

/// What a read does with a row of a site the library set does not have.
#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnknownSite {
    /// The read fails (`DEF0108`).
    #[default]
    Error,
    /// The row is not read (`DEF0146`).
    Skip,
}

/// Which file decides when the nets of a DEF file and of the netlist disagree.
#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NetConflict {
    /// The read fails (`DEF0104`).
    #[default]
    Error,
    /// The connections of the DEF file win (`DEF0144`).
    File,
}

/// The output of `io.read_def` and `io.read_placed_def`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DefRead {
    /// `build` when the file made the netlist, `annotate` when the design had a netlist and
    /// the file added the floorplan and the placement.
    pub mode: String,
    /// The number of components read.
    pub components: u32,
    /// The number of nets made.
    pub nets: u32,
    /// The number of instances of the top module that are not placed.
    pub unplaced: u32,
}

/// `io.read_def` (`placed` is false) and `io.read_placed_def`. Contracts are static, so the
/// fact `placed` needs a command of its own: it also fails when an instance stays unplaced.
struct ReadDefCmd {
    placed: bool,
}

impl Command<Ctx> for ReadDefCmd {
    type Params = ReadDefParams;
    type Output = DefRead;

    fn meta(&self) -> CommandMeta {
        if self.placed {
            CommandMeta::new(
                "io.read_placed_def",
                "Read a DEF file and require a complete placement",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &["def"],
            )
            .with_description(
                "Reads a DEF file like `io.read_def` and fails with `DEF0111` if an instance of the top module is not placed after the read. A failed read leaves the design as it was.\n\n\
                Contracts are static, so the fact `placed` needs a command of its own: this one provides it, and `io.read_def` does not.\n\n\
                Use it to start a flow from an existing placement, for example before `place.check` or `place.detailed`.\n\n\
                `unknown_site = \"skip\"` reads a file whose rows name sites the library set does not have, such as the rows of a tool's own technology file: those rows are not read (note `DEF0146`). The read then succeeds without them, also with no row left; timing with placement-based wires needs no row, and a later step that needs rows, such as `place.legalize` or `place.check`, refuses the design with its own code (`PLC0001`). The skipped rows are not kept: `io.write_def` writes only the rows that were read, and warns when there is none (`DEF0225`).",
            )
            .with_examples(const { &[
                Example::script(
                    "Read a fully placed design",
                    r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
",
                ),
            ]})
            .with_see_also(&["io.read_def", "place.check", "place.legalize"])
            .with_diagnostics(&["DEF0111", "DEF0001", "DEF0101", "DEF0106", "DEF0107", "DEF0108", "DEF0146", "DEF0147", "DEF0148", "DEF0149", "DEF0113", "DEF0150", "DB0228"])
            .with_undoable(true)
            .with_facts(
                &[Fact::Library],
                &[Fact::Netlist, Fact::Floorplan, Fact::Placed],
                &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
            )
        } else {
            CommandMeta::new(
                "io.read_def",
                "Read a DEF file: netlist, floorplan and placement",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &["def"],
            )
            .with_description(
                "Reads a DEF file into the design and uses the loaded libraries for the cells. The wiring of `NETS` and `SPECIALNETS` is read into the route tables. A file that is gzip-compressed (found by its first bytes, not its name) is read as the text it holds (`DEF0150` for a damaged stream).\n\n\
                Without a netlist the file builds the netlist, the die, rows, tracks, I/O pins, blockages, regions, groups and the placement (build mode). With a flat netlist the file is checked against it and adds the same physical data (annotate mode). The result says which mode ran.\n\n\
                Unplaced instances are allowed. Use `io.read_placed_def` when the flow needs every instance placed. A failed read leaves the design as it was.\n\n\
                A row that names a site the library set does not have fails the read (`DEF0108`); with `unknown_site = \"skip\"` such rows are not read and one note (`DEF0146`) counts them per site, so the design may end with a die and no row. The skipped rows are not kept: `io.write_def` writes only the rows that were read, and warns when there is none (`DEF0225`).\n\n\
                In annotate mode a netlist net with one connection, such as the wire on an unused output, may be missing from `NETS`: it is kept as the netlist has it, with one note (`DEF0148`). A missing net with two or more connections fails the read (`DEF0104`).\n\n\
                A file may name a constant as a net, often with `USE TIEOFF`. Such a net, which the netlist has no net for, is skipped when each of its pins and ports is tied to the same constant in the netlist: one note (`DEF0149`) when a port is among them, `DEF0123` for pins alone. The netlist keeps its constants.",
            )
            .with_examples(const { &[
                Example::script(
                    "Build a design from a DEF file",
                    r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_def -def crates/sc-io/testdata/def/sky130_flat.def -label def
",
                ),
                Example::script(
                    "Add the floorplan and placement to a netlist",
                    r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_def -def crates/sc-io/testdata/def/sky130_flat.def -label def
",
                ),
            ]})
            .with_see_also(&["io.read_placed_def", "io.write_def", "floorplan.init"])
            .with_diagnostics(&["DEF0001", "DEF0101", "DEF0102", "DEF0103", "DEF0104", "DEF0144", "DEF0106", "DEF0107", "DEF0108", "DEF0146", "DEF0147", "DEF0148", "DEF0149", "DEF0113", "DEF0121", "DEF0150", "DB0228"])
            .with_undoable(true)
            .with_facts(
                &[Fact::Library],
                &[Fact::Netlist, Fact::Floorplan],
                &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
            )
        }
    }

    fn run(&self, ctx: &mut Ctx, p: ReadDefParams) -> Result<DefRead, Diagnostic> {
        let id = Command::meta(self).id;
        let text = text_of(&p.def, ctx.env.scratch.as_deref())?;
        // The reader gives back the text it has gone past, and reads the nets a batch at a
        // time while the load takes them, so neither the text nor the nets of a large file
        // are all in memory.
        let release = |r| {
            let _ = text.release(r);
        };
        let scratch = ctx.env.scratch.clone().unwrap_or_else(std::env::temp_dir);
        let (model, mut nets) =
            def::read_streamed(text.bytes(), &p.def, Some(&release), Some(&scratch));
        let Some(mut model) = model.filter(|_| !nets.failed()) else {
            let diags = nets.finish(None).0.err().unwrap_or_default();
            return Err(fail(ctx, diags, "reading DEF"));
        };
        let opts = LoadOptions {
            require_placed: self.placed,
            file_nets_win: matches!(p.net_conflict, NetConflict::File),
            skip_unknown_site_rows: matches!(p.unknown_site, UnknownSite::Skip),
            scratch: Some(ctx.env.scratch.clone().unwrap_or_else(std::env::temp_dir)),
        };
        let mut t = ctx.db.begin();
        let loaded = def_io::load_streamed(&mut model, &mut nets, opts, &mut t);
        // A read that fails in the nets fails as a whole: the load is dropped.
        let (model, mut diags) = match nets.finish(Some(model)).0 {
            Ok(r) => r,
            Err(d) => {
                drop(t);
                return Err(fail(ctx, d, "reading DEF"));
            }
        };
        drop(text);
        match loaded {
            Ok((s, d)) => {
                diags.extend(d);
                let _ = t.commit(id);
                if let Err(e) = bind_supplies(ctx, &model) {
                    // The read as a whole fails: take its commit back.
                    let _ = ctx.db.undo();
                    return Err(e);
                }
                for d in diags {
                    ctx.env.emit(d);
                }
                Ok(DefRead {
                    mode: match s.mode {
                        Mode::Build => "build",
                        Mode::Annotate => "annotate",
                    }
                    .to_owned(),
                    components: s.components,
                    nets: s.nets,
                    unplaced: s.unplaced,
                })
            }
            Err(d) => {
                // The loader may leave the transaction part-filled on an internal error, so
                // it is dropped, never committed.
                drop(t);
                diags.extend(d);
                Err(fail(ctx, diags, "reading DEF"))
            }
        }
    }
}

/// Binds the supply pins that the `( * pin )` connections of `SPECIALNETS` name: the nets with
/// `USE POWER` or `USE GROUND` become the supply nets of the design, as `floorplan.supply_nets`
/// declares them, so the checker and the router see a power pin of a cell on its rail. A design
/// that has supply nets already keeps them. One note (`APP1444`) names the pins the file leaves unconnected.
///
/// # Errors
/// The errors of `sc_floorplan::pdn::supply::supply_nets`.
/// The text of the DEF file at `path`, decompressed when it is gzip, in an unlinked file in
/// `scratch` (the system's temporary directory without one) that is mapped: the text of a large
/// file is not held in memory, and a DEF file has no length limit.
fn text_of(path: &str, scratch: Option<&std::path::Path>) -> Result<Mapped, Diagnostic> {
    let cannot_read =
        |e: std::io::Error| Diagnostic::new(IO0002, format!("cannot read {path}: {e}"));
    let file = std::fs::File::open(path).map_err(cannot_read)?;
    let scratch = scratch.map_or_else(std::env::temp_dir, std::path::Path::to_path_buf);
    let mut damaged = None;
    let text = Mapped::written(&scratch, |w| {
        gzip::stream(file, w).map_err(|e| match e {
            gzip::StreamError::Io(e) => e,
            gzip::StreamError::Damaged(e) => {
                let io = std::io::Error::new(e.kind(), e.to_string());
                damaged = Some(e);
                io
            }
        })
    });
    match (text, damaged) {
        (Ok(t), _) => Ok(t),
        (Err(_), Some(e)) => Err(Diagnostic::new(
            DEF0150,
            format!("cannot decompress {path}: {e}"),
        )),
        (Err(e), None) => Err(cannot_read(e)),
    }
}

fn bind_supplies(ctx: &mut Ctx, model: &def::Def) -> Result<(), Diagnostic> {
    let mut decl: Vec<sc_floorplan::pdn::data::Supply> = Vec::new();
    for s in &model.special_supplies {
        let use_ = match s.use_ {
            Some(def::NetUse::Power) => SupplyUse::Power,
            Some(def::NetUse::Ground) => SupplyUse::Ground,
            _ => continue,
        };
        if s.name.value.bit.is_some() {
            continue;
        }
        let pins = s.pins.iter().map(|p| p.value.clone());
        match decl.iter_mut().find(|d| d.net == s.name.value.name) {
            Some(d) => d
                .pins
                .extend(pins.filter(|p| !d.pins.contains(p)).collect::<Vec<_>>()),
            None => decl.push(sc_floorplan::pdn::data::Supply {
                net: s.name.value.name.clone(),
                use_,
                pins: pins.collect(),
            }),
        }
    }
    let snap = ctx.db.snapshot();
    let declared = sc_floorplan::pdn::data_of(&snap.design).is_some_and(|d| !d.supplies.is_empty());
    if decl.is_empty() || declared {
        return Ok(());
    }
    let plan = sc_floorplan::pdn::supply::supply_nets(&snap, &decl)?;
    let top = snap.design.top.ok_or_else(|| {
        Diagnostic::new(sc_floorplan::codes::NO_TOP, "the design has no top module")
    })?;
    let mut t = ctx.db.begin();
    let applied = (|| {
        for n in &plan.add_nets {
            t.add_net(craft_db::ROOT_SCOPE, n, top)?;
        }
        t.set_extension(std::sync::Arc::new(plan.data.clone()))?;
        Ok::<(), craft_db::DbError>(())
    })();
    if let Err(e) = applied {
        drop(t);
        return Err(Diagnostic::from(e));
    }
    let _ = t.commit("io.read_def");
    // `FLP0020` names instance pins; the read gives one note with the count and the names.
    if plan.unconnected > 0 {
        ctx.env.emit(Diagnostic::new(
            crate::codes::DEF_SUPPLY_PINS_UNCONNECTED,
            format!(
                "{} supply pins of cells are not connected by the special nets of the file: {}",
                plan.unconnected,
                plan.unconnected_names.join(", ")
            ),
        ));
    }
    Ok(())
}

/// The DEF version `io.write_def` writes.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
pub(crate) enum DefVersionParam {
    /// DEF 5.8.
    #[serde(rename = "5.8")]
    V58,
    /// DEF 6.0.
    #[serde(rename = "6.0")]
    V60,
}

/// The parameters of `io.write_def`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteDefParams {
    /// The DEF file to write.
    pub out: String,
    /// The DEF version of the text. There is no default.
    pub def_version: DefVersionParam,
    /// How a via of special wiring is written: `via` is the `+ VIA name [orient] ( x y )`
    /// statement (the default), `path` is a point of a routed path,
    /// `NEW layer width + SHAPE shape ( x y ) name`, on the bottom layer of the via. Both
    /// forms are DEF 5.8; `io.read_def` reads both and makes the same rows.
    #[serde(default)]
    pub special_via_form: SpecialViaFormParam,
}

/// The form of the vias in special wiring.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SpecialViaFormParam {
    /// `+ VIA name [orient] ( x y )`.
    #[default]
    Via,
    /// `NEW layer width + SHAPE shape ( x y ) name`.
    Path,
}

/// The output of `io.write_def`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct DefWritten {
    /// The file written.
    pub out: String,
}

struct WriteDefCmd;

impl Command<Ctx> for WriteDefCmd {
    type Params = WriteDefParams;
    type Output = DefWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_def",
            "Write the design as DEF",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the flat design as DEF 5.8 or 6.0: die, rows, tracks, components with their placement, I/O pins, nets, blockages, regions, groups, via definitions and the special and regular wiring.\n\n\
            With DEF 5.8, reading the file with the same libraries gives an equal design. For DEF 6.0 and for unplaced objects the guarantee is narrower; see the design page on DEF import. Content that the text cannot carry is reported as notes.\n\n\
            A design with a die and no row, as `io.read_def` with `unknown_site = \"skip\"` can leave it, is written without a `ROW` statement, with the warning `DEF0225`.\n\n\
            The supply nets of the power grid (`floorplan.supply_nets`) are written in `SPECIALNETS` with `( * pin )` for each PG pin name of the cells that connects to them and `+ USE POWER` or `+ USE GROUND`; a supply net that is not a net of the top module is `FLP0040`.\n\n\
            The ring nets of the I/O ring (`floorplan.finish_io`, stored in the pin rule record) are written in `SPECIALNETS` as well, with `( component pin )` for each pin of the cells of the ring and `+ USE` of the pins; a chip net of `io_ring_nets` that is a net of the top module has its pins added to its entry. A stored ring that is not the ring of the cells and rules now (a pad moved, a rule changed, a cell gone) is `FLP0129`, a power and a ground pin on one net `FLP0130`, a ring net with the name of a signal net `FLP0131`, and one that is a power grid supply net of the other polarity `FLP0132`.\n\n\
            A design with a scan record (the stage `scan`) gets the section `SCANCHAINS` from the record: each chain as a DEF chain with `PARTITION`, `COMMONSCANPINS`, `START`, `FLOATING` and `STOP`; a chain that has fixed cells (falling-edge cells in front of the rising cells, the cell before a shared scan out) is cut into one DEF chain for each run of fixed or of free cells, because a DEF tool may reorder the cells of a chain. A flop with a multiplexer in front of it (`dft.no_scan_twin = mux`) is an `ORDERED` list of two items, the multiplexer and the flop, so a placer keeps them together (`DFT0059` when the multiplexer does not drive the flop). `io.read_def` reads the section back. Without a record the file has no `SCANCHAINS`.\n\n\
            It changes no design state. A design that is not flat, has no die, or has a name DEF cannot hold is an error.",
        )
        .with_examples(const { &[
            Example::script(
                "Write a placed design as DEF 5.8",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
io.write_def -out out/help/flat.def -def_version 5.8 -label write
",
            ),
        ]})
        .with_see_also(&["io.read_def", "io.write_verilog"])
        .with_diagnostics(&["DEF0201", "DEF0202", "DEF0203", "DEF0204", "DEF0212", "DEF0222", "DEF0225", "DFT0001", "DFT0002", "DFT0059", "FLP0040", "FLP0129", "FLP0130", "FLP0131", "FLP0132"])
        .with_outputs(&["out"])
        .with_facts(&[Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteDefParams) -> Result<DefWritten, Diagnostic> {
        let version = match p.def_version {
            DefVersionParam::V58 => Version::V5_8,
            DefVersionParam::V60 => Version::V6_0,
        };
        let form = match p.special_via_form {
            SpecialViaFormParam::Via => def_io::SpecialViaForm::Via,
            SpecialViaFormParam::Path => def_io::SpecialViaForm::Path,
        };
        let snap = ctx.db.snapshot();
        let scan = ScanRecord::of(&snap.design)
            .map(|rec| scan_chains(&snap.design, rec))
            .transpose()?;
        for note in
            crate::def_file::write_def_file(&snap.design, version, form, &p.out, scan.as_ref())?
        {
            ctx.env.emit(note);
        }
        Ok(DefWritten { out: p.out })
    }
}

/// A piece of a record chain: a run of cells that are all fixed or all free.
fn pieces(fixed: &[bool]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < fixed.len() {
        let end = (at..fixed.len())
            .find(|&i| fixed[i] != fixed[at])
            .unwrap_or(fixed.len());
        out.push(at..end);
        at = end;
    }
    out
}

/// The name of port `p` as a DEF pin: `name` or `name[bit]`.
fn pin_name(d: &craft_db::Design, p: craft_core::id::PortId) -> String {
    d.port_names(p.raw()).0
}

/// The DEF partition of a chain: the partition of the record, and for a chain of the falling
/// edge a name of its own, because a rebalance never moves a cell between edges.
fn partition_of(c: &sc_dft::Chain) -> String {
    if c.domain.edge == sc_dft::Edge::Falling && !c.partition.ends_with("_fall") {
        format!("{}_fall", c.partition)
    } else {
        c.partition.clone()
    }
}

/// What one chain cell is in the DEF entries.
struct CellItems {
    /// Where a neighbour's link ends: the component and pin that take the scan data.
    entry: def::ScanItem,
    /// Where a neighbour's link starts: the component and pin that carry it on.
    exit: def::ScanItem,
    /// The cell as one floating item (the flop of a pair).
    item: def::ScanItem,
    /// The multiplexer and the flop of a cell with a multiplexer in front.
    pair: Option<Vec<def::ScanItem>>,
}

/// The output pin of the multiplexer `mux` and the pin of `flop` that it drives, or `None` when
/// no pin of the multiplexer other than `si` shares a net with a pin of the flop other than
/// `so`.
fn mux_link(
    d: &craft_db::Design,
    mux: craft_core::id::InstId,
    flop: craft_core::id::InstId,
    si: craft_core::id::PinId,
    so: craft_core::id::PinId,
) -> Option<(craft_core::id::PinId, craft_core::id::PinId)> {
    for f in d.pins_of(flop) {
        if f == so {
            continue;
        }
        let Some(net) = *d.pins.net.get(f.raw()) else {
            continue;
        };
        if let Some(m) = d
            .pins_of(mux)
            .into_iter()
            .find(|&m| m != si && *d.pins.net.get(m.raw()) == Some(net))
        {
            return Some((m, f));
        }
    }
    None
}

/// The chains of the scan record as DEF `SCANCHAINS`, which `io.write_def` writes.
///
/// A chain is cut where its cells change between free and fixed, because a DEF chain floats its
/// cells: each piece is one DEF chain named `<chain>` (one piece) or `<chain>_<n>`, with `START`
/// the scan in port (`PIN`) or the last cell of the piece before, `FLOATING` its cells with
/// their scan in and scan out pins (`COMMONSCANPINS` when all cells share them) and `STOP` the
/// first cell of the next piece or the scan out port. `PARTITION` is the partition of the chain
/// with `MAXBITS` the length of the longest chain of the partition. A cell with a multiplexer in
/// front of a plain flop is written as an `ORDERED` list of two items, the multiplexer (scan data
/// input to output) and the flop (data pin to scan out pin), so a placer keeps the pair together.
///
/// # Errors
/// `DFT0001` and `DFT0002` for a cell or pin of the record that is gone, `DFT0059` for a
/// multiplexer that does not drive its flop.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the chains in the order of the DEF entry"
)]
pub(crate) fn scan_chains(
    d: &craft_db::Design,
    rec: &ScanRecord,
) -> Result<def::ScanChains, Diagnostic> {
    use craft_core::names::NameLookup;
    let gone = |code: craft_api::diag::Code, chain: &str, pos: usize, what: &str| {
        Diagnostic::new(
            code,
            format!("chain `{chain}` position {pos}: {what}; run `dft.check`"),
        )
    };
    let mut maxbits: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for c in &rec.chains {
        let e = maxbits.entry(partition_of(c)).or_insert(0);
        *e = (*e).max(u32::try_from(c.cells.len()).unwrap_or(u32::MAX));
    }
    let mut out = Vec::new();
    for c in &rec.chains {
        // `items` is what a neighbour sees of a cell: its entry component and pin and its exit
        // component and pin. A cell with a multiplexer in front also has the pair of the two
        // components, the multiplexer first.
        let mut items: Vec<CellItems> = Vec::with_capacity(c.cells.len());
        for (pos, x) in c.cells.iter().enumerate() {
            if x.is_gone() || x.inst.raw() >= d.insts.len() || !d.insts.is_alive(x.inst) {
                return Err(gone(
                    sc_dft::codes::CHAIN_CELL_GONE,
                    &c.name,
                    pos,
                    "the cell is gone",
                ));
            }
            let live = |p: craft_core::id::PinId| p.raw() < d.pins.len() && d.pins.is_alive(p);
            if !live(x.si) || !live(x.so) {
                return Err(gone(
                    sc_dft::codes::CHAIN_PIN_GONE,
                    &c.name,
                    pos,
                    "a scan pin is gone",
                ));
            }
            let pin_name = |p: craft_core::id::PinId| d.name(*d.pins.port.get(p.raw())).to_owned();
            let inst_name = |i: craft_core::id::InstId| d.inst_name(i).into_owned();
            let owner = *d.pins.inst.get(x.si.raw());
            items.push(if owner == x.inst {
                let item = def::ScanItem {
                    comp: inst_name(x.inst),
                    in_pin: Some(pin_name(x.si)),
                    out_pin: Some(pin_name(x.so)),
                    bits: None,
                };
                CellItems {
                    entry: item.clone(),
                    exit: item.clone(),
                    pair: None,
                    item,
                }
            } else {
                // The scan in pin is on the multiplexer in front of the flop: the multiplexer
                // output is the pin of the multiplexer on a net that a pin of the flop is on.
                let (mux_out, flop_in) =
                    mux_link(d, owner, x.inst, x.si, x.so).ok_or_else(|| {
                        gone(
                            MUX_NOT_LINKED,
                            &c.name,
                            pos,
                            "the multiplexer of the cell does not drive the cell",
                        )
                    })?;
                let mux = def::ScanItem {
                    comp: inst_name(owner),
                    in_pin: Some(pin_name(x.si)),
                    out_pin: Some(pin_name(mux_out)),
                    bits: None,
                };
                let flop = def::ScanItem {
                    comp: inst_name(x.inst),
                    in_pin: Some(pin_name(flop_in)),
                    out_pin: Some(pin_name(x.so)),
                    bits: None,
                };
                CellItems {
                    entry: mux.clone(),
                    exit: flop.clone(),
                    item: flop.clone(),
                    pair: Some(vec![mux, flop]),
                }
            });
        }
        let fixed: Vec<bool> = c.cells.iter().map(|x| x.fixed).collect();
        let parts = pieces(&fixed);
        let in_port = match c.scan_in {
            sc_dft::ScanEnd::Port(p) | sc_dft::ScanEnd::SharedPort { port: p, .. } => p,
        };
        let out_port = match c.scan_out {
            sc_dft::ScanEnd::Port(p) | sc_dft::ScanEnd::SharedPort { port: p, .. } => p,
        };
        let n = parts.len();
        for (k, r) in parts.iter().enumerate() {
            let start = if k == 0 {
                ("PIN".to_owned(), Some(pin_name(d, in_port)))
            } else {
                let prev = &items[r.start - 1].exit;
                (prev.comp.clone(), prev.out_pin.clone())
            };
            let stop = if k + 1 == n {
                ("PIN".to_owned(), Some(pin_name(d, out_port)))
            } else {
                let next = &items[r.end].entry;
                (next.comp.clone(), next.in_pin.clone())
            };
            let list: Vec<def::ScanItem> = items[r.clone()]
                .iter()
                .filter(|i| i.pair.is_none())
                .map(|i| i.item.clone())
                .collect();
            let ordered: Vec<Vec<def::ScanItem>> = items[r.clone()]
                .iter()
                .filter_map(|i| i.pair.clone())
                .collect();
            let same = !list.is_empty()
                && list
                    .iter()
                    .all(|it| it.in_pin == list[0].in_pin && it.out_pin == list[0].out_pin);
            let (common, floating) = if same {
                let (i, o) = (list[0].in_pin.clone(), list[0].out_pin.clone());
                let bare = list
                    .into_iter()
                    .map(|it| def::ScanItem {
                        in_pin: None,
                        out_pin: None,
                        ..it
                    })
                    .collect();
                (Some((i, o)), bare)
            } else {
                (None, list)
            };
            out.push(def::DefScanChain {
                name: if n == 1 {
                    c.name.clone()
                } else {
                    format!("{}_{k}", c.name)
                },
                partition: Some({
                    let base = partition_of(c);
                    let max = maxbits.get(&base).copied();
                    // A DEF tool may move cells inside a partition: the fixed cells have a
                    // partition of their own.
                    if fixed[r.start] {
                        (format!("{base}_fixed"), max)
                    } else {
                        (base, max)
                    }
                }),
                common,
                start,
                floating,
                ordered,
                stop,
            });
        }
    }
    Ok(def::ScanChains { chains: out })
}
