//! `io.read_def`, `io.read_placed_def` and `io.write_def`: DEF floorplans and placements.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_dft::ScanRecord;
use sc_dft::codes::MUX_NOT_LINKED;
use sc_floorplan::pdn::data::SupplyUse;
use sc_format::IO0002;
use sc_io::def::{self, LoadOptions, Mode, Version};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ReadDefCmd { placed: false }));
    reg.add(Box::new(ReadDefCmd { placed: true }));
    reg.add(Box::new(WriteDefCmd));
}

/// The parameters of `io.read_def` and `io.read_placed_def`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadDefParams {
    /// The DEF file.
    pub def: String,
}

/// The output of `io.read_def` and `io.read_placed_def`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DefRead {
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
                Use it to start a flow from an existing placement, for example before `place.check` or `place.detailed`.",
            )
            .with_examples(const { &[
                Example::flow(
                    "Read a fully placed design",
                    r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }
"#,
                ),
            ]})
            .with_see_also(&["io.read_def", "place.check", "place.legalize"])
            .with_diagnostics(&["DEF0111", "DEF0001", "DEF0101", "DEF0106", "DEF0107", "DEF0113"])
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
                "Reads a DEF file into the design and uses the loaded libraries for the cells. Routing is not read.\n\n\
                Without a netlist the file builds the netlist, the die, rows, tracks, I/O pins, blockages, regions, groups and the placement (build mode). With a flat netlist the file is checked against it and adds the same physical data (annotate mode). The result says which mode ran.\n\n\
                Unplaced instances are allowed. Use `io.read_placed_def` when the flow needs every instance placed. A failed read leaves the design as it was.",
            )
            .with_examples(const { &[
                Example::flow(
                    "Build a design from a DEF file",
                    r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "def"
command = "io.read_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }
"#,
                ),
                Example::flow(
                    "Add the floorplan and placement to a netlist",
                    r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "def"
command = "io.read_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }
"#,
                ),
            ]})
            .with_see_also(&["io.read_placed_def", "io.write_def", "floorplan.init"])
            .with_diagnostics(&["DEF0001", "DEF0101", "DEF0102", "DEF0103", "DEF0104", "DEF0106", "DEF0107", "DEF0113", "DEF0121"])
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
        let bytes = std::fs::read(&p.def)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {}: {e}", p.def)))?;
        let (model, mut diags) = match def::read(&bytes, &p.def) {
            Ok(r) => r,
            Err(d) => return Err(fail(ctx, d, "reading DEF")),
        };
        let opts = LoadOptions {
            require_placed: self.placed,
        };
        let mut t = ctx.db.begin();
        match def::load(&model, opts, &mut t) {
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
            t.add_net(n, top)?;
        }
        t.set_extension(std::sync::Arc::new(plan.data.clone()))?;
        Ok::<(), sc_db::DbError>(())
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
pub enum DefVersionParam {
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
pub struct WriteDefParams {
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
pub enum SpecialViaFormParam {
    /// `+ VIA name [orient] ( x y )`.
    #[default]
    Via,
    /// `NEW layer width + SHAPE shape ( x y ) name`.
    Path,
}

/// The output of `io.write_def`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DefWritten {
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
            The supply nets of the power grid (`floorplan.supply_nets`) are written in `SPECIALNETS` with `( * pin )` for each PG pin name of the cells that connects to them and `+ USE POWER` or `+ USE GROUND`; a supply net that is not a net of the top module is `FLP0040`.\n\n\
            The ring nets of the I/O ring (`floorplan.finish_io`, stored in the pin rule record) are written in `SPECIALNETS` as well, with `( component pin )` for each pin of the cells of the ring and `+ USE` of the pins; a chip net of `io_ring_nets` that is a net of the top module has its pins added to its entry. A stored ring that is not the ring of the cells and rules now (a pad moved, a rule changed, a cell gone) is `FLP0129`, a power and a ground pin on one net `FLP0130`, a ring net with the name of a signal net `FLP0131`, and one that is a power grid supply net of the other polarity `FLP0132`.\n\n\
            A design with a scan record (`dft.insert`) gets the section `SCANCHAINS` from the record: each chain as a DEF chain with `PARTITION`, `COMMONSCANPINS`, `START`, `FLOATING` and `STOP`; a chain that has fixed cells (falling-edge cells in front of the rising cells, the cell before a shared scan out) is cut into one DEF chain for each run of fixed or of free cells, because a DEF tool may reorder the cells of a chain. A flop with a multiplexer in front of it (`dft.no_scan_twin = mux`) is an `ORDERED` list of two items, the multiplexer and the flop, so a placer keeps them together (`DFT0059` when the multiplexer does not drive the flop). `io.read_def` reads the section back. Without a record the file has no `SCANCHAINS`.\n\n\
            It changes no design state. A design that is not flat, has no die, or has a name DEF cannot hold is an error.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write a placed design as DEF 5.8",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "write"
command = "io.write_def"
params = { out = "out/help/flat.def", def_version = "5.8" }
"#,
            ),
        ]})
        .with_see_also(&["io.read_def", "io.write_verilog"])
        .with_diagnostics(&["DEF0201", "DEF0202", "DEF0203", "DEF0204", "DEF0212", "DEF0222", "DFT0001", "DFT0002", "DFT0059", "FLP0040", "FLP0129", "FLP0130", "FLP0131", "FLP0132"])
        .with_outputs(&["out"])
        .with_facts(&[Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteDefParams) -> Result<DefWritten, Diagnostic> {
        let version = match p.def_version {
            DefVersionParam::V58 => Version::V5_8,
            DefVersionParam::V60 => Version::V6_0,
        };
        let form = match p.special_via_form {
            SpecialViaFormParam::Via => def::SpecialViaForm::Via,
            SpecialViaFormParam::Path => def::SpecialViaForm::Path,
        };
        let snap = ctx.db.snapshot();
        let scan = ScanRecord::of(&snap.design)
            .map(|rec| scan_chains(&snap.design, rec))
            .transpose()?;
        for note in write_def_file(&snap.design, version, form, &p.out, scan.as_ref())? {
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
fn pin_name(d: &sc_db::Design, p: sc_core::id::PortId) -> String {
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
    d: &sc_db::Design,
    mux: sc_core::id::InstId,
    flop: sc_core::id::InstId,
    si: sc_core::id::PinId,
    so: sc_core::id::PinId,
) -> Option<(sc_core::id::PinId, sc_core::id::PinId)> {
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
    d: &sc_db::Design,
    rec: &ScanRecord,
) -> Result<def::ScanChains, Diagnostic> {
    use sc_core::names::NameLookup;
    let gone = |code: sc_api::diag::Code, chain: &str, pos: usize, what: &str| {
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
            let live = |p: sc_core::id::PinId| p.raw() < d.pins.len() && d.pins.is_alive(p);
            if !live(x.si) || !live(x.so) {
                return Err(gone(
                    sc_dft::codes::CHAIN_PIN_GONE,
                    &c.name,
                    pos,
                    "a scan pin is gone",
                ));
            }
            let pin_name = |p: sc_core::id::PinId| d.name(*d.pins.port.get(p.raw())).to_owned();
            let inst_name = |i: sc_core::id::InstId| d.name(*d.insts.name.get(i.raw())).to_owned();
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

/// Writes the flat `design` as DEF to the file `out` with the supply nets of the power grid,
/// and returns the notes of the writer. The one DEF file write of the commands: `io.write_def`
/// and the trial placement file of `opt.buffer`.
///
/// # Errors
/// The errors of `sc_floorplan::pdn::supply::supply_pins`, `sc_floorplan::ring::ring_net_conns`
/// (`FLP0129`, `FLP0130`) and `def::write_ring`, and `IO0002` when the file cannot be written.
pub(crate) fn write_def_file(
    design: &sc_db::Design,
    version: Version,
    special_via_form: def::SpecialViaForm,
    out: &str,
    scan: Option<&def::ScanChains>,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    let supplies: Vec<def::SupplyNet> = sc_floorplan::pdn::supply::supply_pins(design)?
        .into_iter()
        .map(|s| def::SupplyNet {
            net: s.net,
            use_: match s.use_ {
                SupplyUse::Power => def::SupplyUse::Power,
                SupplyUse::Ground => def::SupplyUse::Ground,
            },
            pins: s.pins,
        })
        .collect();
    let rings: Vec<def::RingNet> = sc_floorplan::ring::ring_net_conns(design)?
        .into_iter()
        .map(|r| def::RingNet {
            name: r.name,
            use_: match r.use_ {
                sc_db::library::PinUse::Power => def::SupplyUse::Power,
                sc_db::library::PinUse::Ground => def::SupplyUse::Ground,
                _ => def::SupplyUse::Signal,
            },
            conns: r.conns,
        })
        .collect();
    let clock_nets = sc_ctree::ClockTreeRecord::of(design)
        .map(sc_ctree::ClockTreeRecord::clock_nets)
        .unwrap_or_default();
    let opts = def::WriteOptions {
        special_via_form,
        clock_nets: &clock_nets,
    };
    let written = def::write_ring(design, version, &supplies, &rings, opts, scan)?;
    std::fs::write(out, &written.text)
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
    Ok(written.notes)
}

#[cfg(test)]
mod tests {
    use sc_api::command::CommandKind;
    use sc_api::diag::{Diagnostic, Severity};
    use sc_api::fact::{Fact, FactSet};
    use sc_api::knob::Knobs;
    use sc_db::Db;
    use sc_kernel::Ctx;
    use sc_libbuild::LibFitKnobs;
    use serde_json::json;

    use crate::contract::check_contracts;
    use crate::flow::Flow;
    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    fn run(
        reg: &Registry,
        id: &str,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// The sclib of sky130 in `dir`, built once per call.
    fn sclib(reg: &Registry, dir: &std::path::Path) -> String {
        let hd = sc_testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let out = dir.join("hd.sclib").display().to_string();
        let p = json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        });
        run(reg, "lib.build", &mut ctx(), p).unwrap();
        out
    }

    /// A session with the sky130 library loaded.
    fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
        let lib = sclib(reg, dir);
        let mut ctx = ctx();
        run(
            reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": [lib]}),
        )
        .unwrap();
        let _ = ctx.env.events.take_sorted();
        ctx
    }

    fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
        let (events, _) = ctx.env.events.take_sorted();
        events.into_iter().map(|(_, _, d)| d).collect()
    }

    fn write_file(dir: &std::path::Path, name: &str, text: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    /// A flat netlist for annotate mode: `u3` has a pin on the constant net, `u4` and `u5`
    /// have no connections.
    const FLAT_V: &str = "module top (a, y);\n  input a;\n  output y;\n  wire n;\n  \
        sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n));\n  \
        sky130_fd_sc_hd__buf_1 u2 (.A(n), .X(y));\n  \
        sky130_fd_sc_hd__nand2_1 u3 (.A(n), .B(1'b1), .Y());\n  \
        sky130_fd_sc_hd__buf_1 u4 (.A(), .X());\n  \
        sky130_fd_sc_hd__buf_1 u5 (.A(), .X());\nendmodule\n";

    /// The DEF of [`FLAT_V`] with `comps` as the components.
    fn flat_def(comps: &str, count: u32) -> String {
        format!(
            "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\n\
             UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 9200 5440 ) ;\n\
             ROW r0 unithd 0 0 N DO 20 BY 1 STEP 460 0 ;\n\
             COMPONENTS {count} ;\n{comps}END COMPONENTS\n\
             PINS 2 ;\n - a + NET a + DIRECTION INPUT ;\n - y + NET y + DIRECTION OUTPUT ;\nEND PINS\n\
             NETS 4 ;\n - a ( PIN a ) ( u1 A ) ;\n - n ( u1 Y ) ( u2 A ) ( u3 A ) ;\n \
             - y ( u2 X ) ( PIN y ) ;\n - tie1 ( u3 B ) ;\nEND NETS\nEND DESIGN\n"
        )
    }

    const FLAT_COMPS: &str = " - u1 sky130_fd_sc_hd__inv_1 + PLACED ( 0 0 ) N ;\n \
        - u2 sky130_fd_sc_hd__buf_1 + PLACED ( 1380 0 ) N ;\n \
        - u3 sky130_fd_sc_hd__nand2_1 + PLACED ( 2760 0 ) N ;\n \
        - u4 sky130_fd_sc_hd__buf_1 + PLACED ( 4140 0 ) N ;\n \
        - u5 sky130_fd_sc_hd__buf_1 + PLACED ( 5520 0 ) N ;\n";

    /// A session with the flat netlist read.
    fn flat_session(reg: &Registry, dir: &std::path::Path) -> Ctx {
        let mut ctx = session(reg, dir);
        let v = write_file(dir, "flat.v", FLAT_V);
        run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
        let _ = events(&mut ctx);
        ctx
    }

    #[test]
    fn def_contracts() {
        let reg = standard();
        let m = reg.command("io.read_def").unwrap().meta();
        assert_eq!(m.inputs, ["def"]);
        assert!(m.outputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.requires, [Fact::Library]);
        assert_eq!(m.provides, [Fact::Netlist, Fact::Floorplan]);
        assert_eq!(
            m.invalidates,
            [
                Fact::Placed,
                Fact::Legal,
                Fact::Parasitics,
                Fact::GlobalRouted
            ]
        );
        assert!(m.undoable);
        assert_eq!(m.kind, CommandKind::Mutation);
        let m = reg.command("io.read_placed_def").unwrap().meta();
        assert_eq!(m.inputs, ["def"]);
        assert!(m.outputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.requires, [Fact::Library]);
        assert_eq!(m.provides, [Fact::Netlist, Fact::Floorplan, Fact::Placed]);
        assert_eq!(
            m.invalidates,
            [Fact::Legal, Fact::Parasitics, Fact::GlobalRouted]
        );
        assert!(m.undoable);
        assert_eq!(m.kind, CommandKind::Mutation);
        let m = reg.command("io.write_def").unwrap().meta();
        assert!(m.inputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.outputs, ["out"]);
        assert_eq!(m.requires, [Fact::Netlist, Fact::Floorplan]);
        assert!(m.provides.is_empty() && m.invalidates.is_empty());
        assert_eq!(m.kind, CommandKind::Query);
        assert!(!m.undoable);
    }

    #[test]
    fn facts_after_the_read_steps() {
        let reg = standard();
        let step = |path: &str, cmd: &str, params: &str| {
            format!("[[step]]\npath = \"{path}\"\ncommand = \"{cmd}\"\nparams = {params}\n")
        };
        let facts = |cmd: &str| {
            let text = [
                step("lib", "lib.load", "{ corner = \"tt\", sclib = [\"x\"] }"),
                step("def", cmd, "{ def = \"x.def\" }"),
            ]
            .concat();
            let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
            check_contracts(&reg, &flow, &[1]).unwrap().out[1].unwrap()
        };
        let set = |fs: &[Fact]| fs.iter().copied().collect::<FactSet>();
        assert_eq!(
            facts("io.read_def"),
            set(&[Fact::Library, Fact::Netlist, Fact::Floorplan])
        );
        assert_eq!(
            facts("io.read_placed_def"),
            set(&[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed])
        );
    }

    #[test]
    fn read_def_sky130_build() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let def = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        let r = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "build");
        assert_eq!(r["components"], 20);
        assert_eq!(r["nets"], 20);
        assert_eq!(r["unplaced"], 0);
        let stats = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
        assert_eq!(stats["insts"], 20);
        assert_eq!(stats["nets"], 20);
        let d = ctx.db.snapshot().design;
        assert!(d.top.is_some());
        assert_eq!(d.io_pins.len(), 7);
        // The file uses nothing that gives a note or a warning.
        let ev = events(&mut ctx);
        assert_eq!(ev.len(), 0, "{ev:#?}");
        // Undo takes the whole read back.
        ctx.db.undo().unwrap();
        assert!(ctx.db.snapshot().design.top.is_none());
        assert!(ctx.db.snapshot().design.libs.is_some());
    }

    #[test]
    fn read_def_6_0_sky130_build() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let def = write_file(dir.path(), "s60.def", sc_testdata::SKY130_60_DEF);
        let r = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "build");
        assert_eq!(r["components"], 3);
        // The three nets of NETS and VPWR, which only SPECIALNETS declares and which has
        // wiring.
        assert_eq!(r["nets"], 4);
        assert_eq!(r["unplaced"], 0);
        let d = ctx.db.snapshot().design;
        // The wiring: the VPWR rail (special) and two regular wires.
        assert_eq!(d.segs.len(), 3);
        let special = d
            .segs
            .kind
            .iter()
            .filter(|k| **k == sc_db::RouteKind::Special);
        assert_eq!(special.count(), 1);
        // The 6.0 pin shapes are absolute: each pin sits at the low corner of its shape.
        let at: Vec<_> = (0..d.io_pins.len())
            .map(|i| {
                let p = *d.io_pins.at.get(i);
                (p.x, p.y)
            })
            .collect();
        assert_eq!(at, [(160, 0), (1080, 0)]);
        // What the 6.0 file adds that the database does not hold is noted, never warned.
        let ev = events(&mut ctx);
        assert!(ev.iter().any(|e| e.code().as_str() == "DEF0003"), "{ev:#?}");
        assert!(
            ev.iter()
                .all(|e| e.severity() == sc_api::diag::Severity::Note),
            "{ev:#?}"
        );
    }

    #[test]
    fn read_def_orfs_pins_build_and_round_trip() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut a = session(&reg, dir.path());
        let def = write_file(dir.path(), "orfs.def", sc_testdata::ORFS_PINS_DEF);
        let r = run(&reg, "io.read_def", &mut a, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "build");
        assert_eq!(r["components"], 2);
        let _ = events(&mut a);
        // One I/O pin per shape: three for each of VDD and VSS, one for each signal pin.
        let d = a.db.snapshot().design;
        let per_port: Vec<usize> = (0..d.ports.len())
            .map(|p| d.io_pins_of(sc_core::id::PortId::new(p)).len())
            .collect();
        assert_eq!(per_port, [3, 3, 1, 1]);
        let vdd = d.io_pins_of(sc_core::id::PortId::new(0));
        let ys: Vec<i32> = vdd
            .iter()
            .map(|io| d.io_pins.shape.get(io.raw()).lo.y)
            .collect();
        assert_eq!(ys, [-800, -28_000, -55_200]);
        // The writer gives them back as one port of three shapes; read again, equal.
        let out = dir.path().join("out.def").display().to_string();
        run(
            &reg,
            "io.write_def",
            &mut a,
            json!({"out": out, "def_version": "5.8"}),
        )
        .unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(
            text.contains(
                " - VDD + NET VDD + DIRECTION INOUT + LAYER met5 ( -243340 -800 ) ( 243340 800 ) + LAYER met5 ( -243340 -28000 ) ( 243340 -26400 ) + LAYER met5 ( -243340 -55200 ) ( 243340 -53600 ) + FIXED ( 248400 467840 ) N ;"
            ),
            "{text}"
        );
        let dir2 = tempfile::tempdir().unwrap();
        let mut b = session(&reg, dir2.path());
        run(&reg, "io.read_def", &mut b, json!({"def": out})).unwrap();
        assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));
    }

    #[test]
    fn read_placed_def_sky130_build() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let def = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        let r = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "build");
        assert_eq!(r["components"], 20);
        assert_eq!(r["unplaced"], 0);
    }

    #[test]
    fn placed_def_rejects_unplaced() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = flat_session(&reg, dir.path());
        // `u4` is missing from COMPONENTS and `u5` is UNPLACED.
        let comps = FLAT_COMPS
            .replace(" - u4 sky130_fd_sc_hd__buf_1 + PLACED ( 4140 0 ) N ;\n", "")
            .replace(
                "u5 sky130_fd_sc_hd__buf_1 + PLACED ( 5520 0 ) N",
                "u5 sky130_fd_sc_hd__buf_1 + UNPLACED",
            );
        let def = write_file(dir.path(), "f.def", &flat_def(&comps, 4));
        let before = ctx.db.snapshot().design;
        let epoch = ctx.db.snapshot().epoch;
        let e = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap_err();
        assert_eq!(e.code().as_str(), "DEF0111");
        assert!(e.message.contains("2 instances"), "{}", e.message);
        // The message names the first of them.
        assert!(e.message.contains("`u4`") || e.message.contains("`u5`"));
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
        // The newest group is still the Verilog read: undo reverts it.
        ctx.db.undo().unwrap();
        assert!(ctx.db.snapshot().design.top.is_none());
        ctx.db.redo().unwrap();
        assert!(ctx.db.snapshot().design.top.is_some());
        let _ = events(&mut ctx);
        let r = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "annotate");
        assert_eq!(r["unplaced"], 2);
        assert_eq!(r["components"], 4);
        // Both `u4` (missing from the file) and `u5` (UNPLACED) are the unplaced ones.
        let d = ctx.db.snapshot().design;
        let mut unplaced: Vec<String> = (0..d.insts.len())
            .filter(|&i| *d.insts.status.get(i) == sc_db::PlaceStatus::Unplaced)
            .map(|i| ctx.db.name(*d.insts.name.get(i)).to_owned())
            .collect();
        unplaced.sort();
        assert_eq!(unplaced, ["u4", "u5"]);
    }

    #[test]
    fn placed_def_in_build_mode_rejects_an_unplaced_component() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let bad = sc_testdata::SKY130_SMALL_DEF.replace(
            "b3 sky130_fd_sc_hd__buf_1 + PLACED ( 5980 0 ) N",
            "b3 sky130_fd_sc_hd__buf_1 + UNPLACED",
        );
        let def = write_file(dir.path(), "u.def", &bad);
        let before = ctx.db.snapshot().design;
        let epoch = ctx.db.snapshot().epoch;
        let e = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap_err();
        assert_eq!(e.code().as_str(), "DEF0111");
        assert!(e.message.contains("1 instance is"), "{}", e.message);
        assert!(e.message.contains("`b3`"), "{}", e.message);
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
        ctx.db.undo().unwrap();
        assert!(ctx.db.snapshot().design.libs.is_none());
        ctx.db.redo().unwrap();
        // `io.read_def` takes the same file and counts the instance.
        let r = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "build");
        assert_eq!(r["components"], 20);
        assert_eq!(r["unplaced"], 1);
    }

    #[test]
    fn annotate_with_constant_nets_and_notes() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = flat_session(&reg, dir.path());
        let netlist = ctx.db.snapshot().design;
        let nets_before = netlist.nets.len();
        let def = write_file(dir.path(), "f.def", &flat_def(FLAT_COMPS, 5));
        let r = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
        assert_eq!(r["mode"], "annotate");
        assert_eq!(r["components"], 5);
        assert_eq!(r["unplaced"], 0);
        let d = ctx.db.snapshot().design;
        assert_eq!(d.nets.len(), nets_before);
        assert_eq!(d.io_pins.len(), 2);
        // The tie net of the file is skipped with a note that reaches the step.
        let ev = events(&mut ctx);
        assert!(ev.iter().any(|e| e.code().as_str() == "DEF0123"), "{ev:#?}");
        assert!(ev.iter().all(|e| e.severity() != Severity::Error));
    }

    #[test]
    fn failed_read_commits_nothing() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = flat_session(&reg, dir.path());
        let before = ctx.db.snapshot().design;
        let epoch = ctx.db.snapshot().epoch;
        let mut fails = |name: &str, text: &str, code: &str| {
            let def = write_file(dir.path(), name, text);
            for cmd in ["io.read_def", "io.read_placed_def"] {
                let e = run(&reg, cmd, &mut ctx, json!({"def": def})).unwrap_err();
                assert_eq!(e.severity(), Severity::Error);
                assert_eq!(e.code().as_str(), code, "{e:?}");
                assert!(before.content_eq(&ctx.db.snapshot().design));
                assert_eq!(ctx.db.snapshot().epoch, epoch);
            }
        };
        fails("syntax.def", "VERSION 5.8 ;\nDESIGN top\n", "DEF0001");
        // A wrong design name stops annotate mode.
        let wrong = flat_def(FLAT_COMPS, 5).replace("DESIGN top", "DESIGN other");
        fails("wrong.def", &wrong, "DEF0115");
        // A missing file is IO0002.
        let e = run(
            &reg,
            "io.read_def",
            &mut ctx,
            json!({"def": dir.path().join("none.def").display().to_string()}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
        // Nothing was committed: the newest group is the Verilog read.
        ctx.db.undo().unwrap();
        assert!(ctx.db.snapshot().design.top.is_none());
    }

    #[test]
    fn failed_build_read_leaves_the_library_only_design() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let before = ctx.db.snapshot().design;
        let epoch = ctx.db.snapshot().epoch;
        let bad = sc_testdata::SKY130_SMALL_DEF.replace("buf_1 + PLACED", "nope_1 + PLACED");
        let def = write_file(dir.path(), "bad.def", &bad);
        let e = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap_err();
        assert_eq!(e.severity(), Severity::Error);
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
        ctx.db.undo().unwrap();
        assert!(ctx.db.snapshot().design.libs.is_none());
        ctx.db.redo().unwrap();
        // The design is still empty, so a good read works.
        let good = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        run(&reg, "io.read_def", &mut ctx, json!({"def": good})).unwrap();
    }

    #[test]
    fn second_read_is_def0121() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let def = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
        let before = ctx.db.snapshot().design;
        let epoch = ctx.db.snapshot().epoch;
        let e = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap_err();
        assert_eq!(e.code().as_str(), "DEF0121");
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
    }

    #[test]
    fn write_def_round_trip_sky130() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut a = session(&reg, dir.path());
        let def = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        run(&reg, "io.read_def", &mut a, json!({"def": def})).unwrap();
        let _ = events(&mut a);
        let out = dir.path().join("out.def").display().to_string();
        let w = run(
            &reg,
            "io.write_def",
            &mut a,
            json!({"out": out, "def_version": "5.8"}),
        )
        .unwrap();
        assert_eq!(w["out"], json!(out));
        // DEF 5.8 carries everything of this design, so there are no notes.
        let ev = events(&mut a);
        assert_eq!(ev.len(), 0, "{ev:#?}");
        let dir2 = tempfile::tempdir().unwrap();
        let mut b = session(&reg, dir2.path());
        run(&reg, "io.read_placed_def", &mut b, json!({"def": out})).unwrap();
        assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));
        // The same bytes every time, and from either session.
        let again = dir.path().join("again.def").display().to_string();
        let args = |o: &str| json!({"out": o, "def_version": "5.8"});
        run(&reg, "io.write_def", &mut a, args(&again)).unwrap();
        let out_b = dir2.path().join("out.def").display().to_string();
        run(&reg, "io.write_def", &mut b, args(&out_b)).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(bytes, std::fs::read(&again).unwrap());
        assert_eq!(bytes, std::fs::read(&out_b).unwrap());
        // The writer is a query: nothing was committed.
        assert!(b.db.snapshot().design.content_eq(&a.db.snapshot().design));
    }

    #[test]
    fn write_def_6_0_reads_back() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut a = session(&reg, dir.path());
        let def = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        run(&reg, "io.read_def", &mut a, json!({"def": def})).unwrap();
        let _ = events(&mut a);
        let out = dir.path().join("out60.def").display().to_string();
        run(
            &reg,
            "io.write_def",
            &mut a,
            json!({"out": out, "def_version": "6.0"}),
        )
        .unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("VERSION 6.0 ;"), "{text}");
        // The pin shapes of the file do not start at (0, 0), so 6.0 reports the split of
        // every pin. The note reaches the step with its count.
        let ev = events(&mut a);
        assert_eq!(ev.len(), 1, "{ev:#?}");
        assert_eq!(ev[0].code().as_str(), "DEF0215");
        assert_eq!(ev[0].severity(), Severity::Note);
        assert_eq!(ev[0].payload["count"], 7);
        let dir2 = tempfile::tempdir().unwrap();
        let mut b = session(&reg, dir2.path());
        let r = run(&reg, "io.read_def", &mut b, json!({"def": out})).unwrap();
        assert_eq!(r["components"], 20);
        assert_eq!(r["nets"], 20);
        assert_eq!(b.db.snapshot().design.io_pins.len(), 7);
    }

    #[test]
    fn write_def_params_and_errors() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let def = write_file(dir.path(), "s.def", sc_testdata::SKY130_SMALL_DEF);
        run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
        let out = dir.path().join("o.def").display().to_string();
        // The version is required and only 5.8 and 6.0 exist.
        for p in [
            json!({"out": out}),
            json!({"out": out, "def_version": "5.7"}),
            json!({"out": out, "def_version": 5.8}),
            json!({"out": out, "def_version": "5.8", "extra": 1}),
        ] {
            let e = run(&reg, "io.write_def", &mut ctx, p).unwrap_err();
            assert_eq!(e.code().as_str(), "API0001", "{e:?}");
        }
        assert!(!std::path::Path::new(&out).exists());
        // An unwritable path is IO0002.
        let e = run(
            &reg,
            "io.write_def",
            &mut ctx,
            json!({"out": dir.path().join("no/dir/o.def").display().to_string(), "def_version": "5.8"}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        // A design without a netlist is a writer error.
        let mut empty = session(&reg, dir.path());
        let e = run(
            &reg,
            "io.write_def",
            &mut empty,
            json!({"out": out, "def_version": "5.8"}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "DEF0207");
    }
}
