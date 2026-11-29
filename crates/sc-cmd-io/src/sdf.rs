//! `io.write_sdf`: the delays and timing checks of the timer as SDF, for a gate-level simulator.
//!
//! The file is named as `io.write_verilog` names the netlist: an instance is the path of its
//! instance names from the top (each name as the netlist writer takes it, `sc_io::verilog::
//! written_name`, with the characters SDF has a meaning for escaped), a cell type is the name of
//! the library cell, a pin is the pin of the cell. `sc_timing::sdf::sdf_to` makes the cells and
//! this command writes them to the file as they come (`sc_sdf::Writer`), so the memory is the
//! timer plus one wave of cells, not the file. A failed run removes the file.

use std::io::{BufWriter, Write as _};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::id::{InstId, PortId};
use sc_db::library::Master;
use sc_db::{Design, MasterRef};
use sc_kernel::{Backend, Ctx};
use sc_sdf::{Cell, Header, WriteError, Writer};
use sc_timing::sdf::{Names, NetSource, SdfOpts, SdfSink, sdf_to};
use sc_timing::{SdfKnobs, Timer, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::SDF_WRITE_MODES;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteSdfCmd));
}

/// The parameters of `io.write_sdf`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteSdfParams {
    /// The SDF file to write.
    pub path: String,
    /// The mode to write. Needed when the scenarios of the design are in more than one mode
    /// (`APP1445`); the file has the delays and checks of that mode.
    #[serde(default)]
    pub mode: Option<String>,
    /// The corner of the first value of every `min:typ:max` triple, read on its early side. A
    /// corner is the name of the corner of a scenario of the mode (a corner name is a parameter
    /// and not a knob, because a knob has no free-text kind).
    #[serde(default)]
    pub min_corner: Option<String>,
    /// The corner of the second value of every triple, read on its late side.
    #[serde(default)]
    pub typ_corner: Option<String>,
    /// The corner of the third value of every triple, read on its late side.
    #[serde(default)]
    pub max_corner: Option<String>,
}

/// The corners of the three places of a value.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SdfCorners {
    /// The corner of the first place, `null` when the place is empty or the values are single.
    pub min: Option<String>,
    /// The corner of the second place.
    pub typ: Option<String>,
    /// The corner of the third place, or of the single values.
    pub max: Option<String>,
}

/// The nets by the source of their delays.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SdfNets {
    /// Nets timed from stored parasitics.
    pub stored: u64,
    /// Nets timed with the wire estimate.
    pub estimated: u64,
    /// Nets timed with the estimate because their stored network is not usable.
    pub unusable: u64,
}

/// What the file does not hold because the timer has no value for it.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SdfUntimed {
    /// Delay arcs.
    pub arcs: u64,
    /// Timing checks.
    pub checks: u64,
    /// Net arcs.
    pub nets: u64,
}

/// The output of `io.write_sdf`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SdfWritten {
    /// The file, as given.
    pub path: String,
    /// The mode of the file.
    pub mode: String,
    /// The corners of the columns.
    pub corners: SdfCorners,
    /// Whether the file has single values (fewer than two corners named) and not triples.
    pub single_values: bool,
    /// The cells written, the interconnect cells included.
    pub cells: u64,
    /// The path delays (`IOPATH`).
    pub iopaths: u64,
    /// The timing checks.
    pub checks: u64,
    /// The `INTERCONNECT` entries.
    pub interconnects: u64,
    /// Where the interconnect delays come from: `stored` parasitics, the wire `estimate`, or
    /// `none` (no wire model: the net delays are zero).
    pub net_source: String,
    /// The nets by the source of their delays.
    pub nets: SdfNets,
    /// What the file leaves out because the SDF subset cannot express it, by code and count (a
    /// warning each).
    pub unexpressed: std::collections::BTreeMap<String, u64>,
    /// What the file leaves out because the timer has no value for it.
    pub untimed: SdfUntimed,
}

/// The names of the written netlist, as SDF identifiers.
struct SdfNames {
    /// The instance of each module that is instantiated, by module row.
    owner: Vec<Option<InstId>>,
}

impl SdfNames {
    fn new(d: &Design) -> Self {
        let mut owner = vec![None; d.modules.len() as usize];
        for i in 0..d.insts.len() {
            if !d.insts.is_alive(InstId::new(i)) {
                continue;
            }
            if let MasterRef::Module(m) = *d.insts.master.get(i)
                && let Some(slot) = owner.get_mut(m.index())
                && slot.is_none()
            {
                *slot = Some(InstId::new(i));
            }
        }
        SdfNames { owner }
    }
}

/// The name the netlist writer gives `name`; a name it refuses stays as it is, and the SDF writer
/// refuses it too if it cannot hold it.
fn written(name: &str) -> String {
    sc_io::verilog::written_name(name).unwrap_or_else(|_| name.to_owned())
}

/// An SDF name for a name with an optional bit select at its end (`din0[3]`): the base escaped,
/// the select as it is.
fn with_select(name: &str) -> String {
    if let Some(base) = name.strip_suffix(']')
        && let Some((base, idx)) = base.rsplit_once('[')
        && !base.is_empty()
        && !idx.is_empty()
        && idx.bytes().all(|b| b.is_ascii_digit())
    {
        return format!("{}[{idx}]", sc_sdf::escape_name(&written(base)));
    }
    sc_sdf::escape_name(&written(name))
}

impl Names for SdfNames {
    fn instance(&self, d: &Design, inst: InstId, divider: char) -> String {
        let seg =
            |i: InstId| sc_sdf::escape_name(&written(d.names.get(d.insts.name.get(i.raw()).raw())));
        let mut segs = vec![seg(inst)];
        let mut module = *d.insts.parent.get(inst.raw());
        // The hierarchy is a tree (the timer refuses a shared module); the bound keeps a broken
        // design from looping.
        for _ in 0..self.owner.len() {
            let Some(Some(up)) = self.owner.get(module.index()) else {
                break;
            };
            segs.push(seg(*up));
            module = *d.insts.parent.get(up.raw());
        }
        segs.reverse();
        segs.join(&divider.to_string())
    }

    fn celltype(&self, name: &str) -> String {
        written(name)
    }

    fn pin(&self, master: &Master, name: &str) -> String {
        // The pins of a bus port are written as bit selects of the bus, as the netlist writer
        // connects them; any other pin, with brackets or not, is one name.
        let in_bus = master.buses.iter().any(|b| {
            b.pins.iter().any(|&i| {
                master
                    .pins
                    .get(usize::from(i))
                    .is_some_and(|p| p.name == name)
            })
        }) || !master.has_liberty;
        if in_bus {
            with_select(name)
        } else {
            sc_sdf::escape_name(&written(name))
        }
    }

    fn port(&self, d: &Design, port: PortId) -> String {
        let name = d.names.get(d.ports.name.get(port.raw()).raw());
        match d.ports.bit_of(port) {
            Some(b) => format!("{}[{b}]", sc_sdf::escape_name(&written(name))),
            None => sc_sdf::escape_name(&written(name)),
        }
    }
}

/// The diagnostic of an error of the file or of the writer.
fn file_error(e: &std::io::Error, path: &str) -> Diagnostic {
    match e.get_ref().and_then(|r| r.downcast_ref::<WriteError>()) {
        Some(w) => Diagnostic::new(w.code.clone(), w.message.clone()),
        None => Diagnostic::new(sc_format::IO0002, format!("cannot write {path}: {e}")),
    }
}

/// The file, written as the cells come.
struct FileSink {
    path: String,
    /// Whether this run created the file.
    created: bool,
    writer: Option<Writer<BufWriter<std::fs::File>>>,
}

impl SdfSink for FileSink {
    fn header(&mut self, header: &Header) -> Result<(), Diagnostic> {
        let file = std::fs::File::create(&self.path).map_err(|e| file_error(&e, &self.path))?;
        self.created = true;
        self.writer = Some(
            Writer::new(header, BufWriter::new(file)).map_err(|e| file_error(&e, &self.path))?,
        );
        Ok(())
    }

    fn cell(&mut self, cell: Cell) -> Result<(), Diagnostic> {
        match self.writer.as_mut() {
            Some(w) => w.cell(&cell).map_err(|e| file_error(&e, &self.path)),
            None => Err(Diagnostic::new(
                sc_timing::codes::INVARIANT,
                "a cell before the header of the SDF file",
            )),
        }
    }
}

impl FileSink {
    fn finish(&mut self) -> Result<(), Diagnostic> {
        let w = self.writer.take().ok_or_else(|| {
            Diagnostic::new(sc_timing::codes::INVARIANT, "the SDF file has no header")
        })?;
        let mut out = w.finish().map_err(|e| file_error(&e, &self.path))?;
        out.flush().map_err(|e| file_error(&e, &self.path))
    }
}

struct WriteSdfCmd;

impl Command<Ctx> for WriteSdfCmd {
    type Params = WriteSdfParams;
    type Output = SdfWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_sdf",
            "Write the delays and timing checks of the timer as SDF",
            CommandKind::Query,
            Stability::Experimental,
            &["timing", "wire", "sdf", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Writes the delays and timing checks of the timer as an SDF 3.0 file (IEEE Std 1497-2001) to `path`, for the back-annotation of a gate-level simulation of the netlist that `io.write_verilog` writes. The instances, cell types and pins are named as that netlist names them: an instance is the path of its instance names from the top, joined by `sdf.divider`, and a character that SDF gives a meaning (the divider, a bracket) is written after a backslash.\n\n\
            Per instance the file has an `IOPATH` for every delay arc of the library (with its `sdf_cond` or its `when` condition, and the clock edge of a clock-to-output arc), the timing checks (`SETUP`, `HOLD`, `RECOVERY`, `REMOVAL`, joined into `SETUPHOLD` and `RECREM` where the library has both, `WIDTH` and `PERIOD`), and in a cell of the design top an `INTERCONNECT` for every net arc. The values are the delays and limits the timer computes at its slews and loads. The interconnect delays come from the stored parasitics (`route.extract`, `io.read_spef`) of the nets that have them and otherwise from the wire estimate of the timer: set `timing.wire = steiner` on a placed design, because with `timing.wire = none` they are zero. A note says which.\n\n\
            Every value is a `min:typ:max` triple when two or three corners are named, and a single value otherwise. `min_corner` gives the first place from the early side of that corner, `typ_corner` the second and `max_corner` the third from the late side of theirs; a corner is the name of the corner of a scenario of the mode. The corner names are parameters, because a knob has no free-text kind. With none named the file has single values of the late side of the first scenario, and with one named of that corner (a note says so); with two or three a place without a corner is empty (a note says which). One file holds one mode: name it with `mode` when the scenarios are in more than one (`APP1445`). The knobs `sdf.divider` (`/` or `.`) and `sdf.timescale` (`1ps`, `10ps`, `100ps`, `1ns`) set the divider and the unit of every time; a time is written exactly in that unit.\n\n\
            Nothing is left out silently. A library arc with no SDF form (a three-state arc, a non-sequential check), a condition SDF cannot hold, a check with a condition and no start or end condition, limits SDF cannot hold (a negative limit) and pulse width groups that differ between corners are counted with a warning of their own code and named by cell and arc; arcs, checks and nets the timer has no value for are counted in a note. The output gives the counts. The file is written as the cells are made, in file order, so its memory does not grow with the design; a run that fails removes it. The command changes nothing in the design.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write the delays of a design for a simulator, with the early and the late side of one corner",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "sdf"
command = "io.write_sdf"
params = { path = "out/help/flat.sdf", min_corner = "tt", max_corner = "tt" }
"#,
            ),
        ]})
        .with_see_also(&["io.write_verilog", "io.write_spef", "timing.report"])
        .with_diagnostics(&[
            "APP1445", "TIM0803", "TIM0820", "TIM0807", "TIM0808", "TIM0809", "TIM0810", "TIM0811",
            "TIM0812", "TIM0813", "TIM0814", "TIM0815", "TIM0816", "TIM0817", "TIM0818",
            "TIM0819", "SDF0001", "SDF0002", "SDF0003", "SDF0004", "SDF0005", "SDF0006",
            "SDF0007", "SDF0008", "SDF0009", "IO0002",
        ])
        .with_phases(&["build", "write"])
        .with_outputs(&["path"])
        .with_plain_strings(&["mode", "min_corner", "typ_corner", "max_corner"])
        .with_summary(&["io.sdf.cells", "io.sdf.iopaths", "io.sdf.checks", "io.sdf.interconnects"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[],
            &[],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pass: read the parameters, write the file, report"
    )]
    fn run(&self, ctx: &mut Ctx, p: WriteSdfParams) -> Result<SdfWritten, Diagnostic> {
        ctx.env.backend("sta", &[Backend::Cpu])?;
        let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
        let wire = WireKnobs::from_values(&ctx.env.knobs)?;
        let sdf_knobs = SdfKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        if p.mode.is_none() {
            let scen = sc_db::scenarios::effective(&d.scenarios, &d.corners, &d.constraints);
            let mut modes: Vec<&str> = Vec::new();
            for s in &scen {
                if !modes.contains(&s.mode.as_str()) {
                    modes.push(&s.mode);
                }
            }
            if modes.len() > 1 {
                return Err(Diagnostic::new(
                    SDF_WRITE_MODES,
                    format!(
                        "the scenarios are in {} modes ({}); name one with `mode`",
                        modes.len(),
                        modes.join(", ")
                    ),
                ));
            }
        }
        let build = ctx.env.live.phase("build");
        let (mut timer, notes) = match &p.mode {
            Some(m) => Timer::new_in_mode(&snap, m, &knobs, &wire, &ctx.env.job),
            None => Timer::new(&snap, &knobs, &wire, &ctx.env.job),
        }
        .map_err(|e| {
            let (others, first) = sc_timing::timer::problems(e);
            for o in others {
                ctx.env.emit(o);
            }
            first
        })?;
        drop(build);
        for n in notes {
            ctx.env.emit(n);
        }
        // A value outside the lists of the knobs gets to `sdf_to`, which refuses it (`TIM0809`).
        let divider = sdf_knobs.divider.chars().next().unwrap_or('\0');
        let timescale_ps = match sdf_knobs.timescale.as_str() {
            "1ps" => 1,
            "10ps" => 10,
            "100ps" => 100,
            "1ns" => 1000,
            _ => 0,
        };
        let opts = SdfOpts {
            mode: p.mode.clone(),
            min_corner: p.min_corner,
            typ_corner: p.typ_corner,
            max_corner: p.max_corner,
            divider,
            timescale_ps,
        };
        let libs = d.libs.as_deref().ok_or_else(|| {
            Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            )
        })?;
        let names = SdfNames::new(d);
        let mode = timer
            .scenarios()
            .first()
            .map_or_else(String::new, |s| s.mode.clone());
        let mut sink = FileSink {
            path: p.path.clone(),
            created: false,
            writer: None,
        };
        let _write = ctx.env.live.phase("write");
        let threads = sc_kernel::threads();
        let done = sdf_to(&mut timer, d, libs, &opts, &names, threads, &mut sink)
            .and_then(|r| sink.finish().map(|()| r));
        let report = match done {
            Ok(r) => r,
            Err(e) => {
                // A file that was started is not a result.
                if sink.created {
                    drop(sink);
                    let _ = std::fs::remove_file(&p.path);
                }
                return Err(e);
            }
        };
        for n in &report.notes {
            ctx.env.emit(n.clone());
        }
        let n = |x: usize| x as u64;
        let out = SdfWritten {
            path: p.path,
            mode,
            corners: SdfCorners {
                min: report.corners[0].clone(),
                typ: report.corners[1].clone(),
                max: report.corners[2].clone(),
            },
            single_values: report.single,
            cells: n(report.cells),
            iopaths: n(report.iopaths),
            checks: n(report.checks),
            interconnects: n(report.interconnects),
            net_source: match report.net_source {
                NetSource::Extracted => "stored",
                NetSource::Estimated => "estimate",
                NetSource::NoWire => "none",
            }
            .to_owned(),
            nets: SdfNets {
                stored: report.nets_by_origin[0],
                estimated: report.nets_by_origin[1],
                unusable: report.nets_by_origin[2],
            },
            unexpressed: report
                .unexpressed_counts
                .iter()
                .map(|(k, v)| (k.clone(), n(*v)))
                .collect(),
            untimed: SdfUntimed {
                arcs: n(report.untimed_arcs),
                checks: n(report.untimed_checks),
                nets: n(report.untimed_nets),
            },
        };
        #[allow(clippy::cast_precision_loss, reason = "counts for reporting")]
        for (name, v) in [
            ("io.sdf.cells", out.cells as f64),
            ("io.sdf.iopaths", out.iopaths as f64),
            ("io.sdf.checks", out.checks as f64),
            ("io.sdf.interconnects", out.interconnects as f64),
        ] {
            ctx.env.events.metric(None, name, v);
        }
        Ok(out)
    }
}
