//! `io.write_gds`: the placed and routed design as a GDSII stream, optionally gzip compressed.
//!
//! The stream is encoded in chunks of a fixed number of rows ([`sc_io::gds::CHUNK_ROWS`]) in
//! parallel, a batch of `threads * BATCH_PER_THREAD` chunks at a time, and the batch is written
//! in chunk order. A `.gds.gz` file is the prefix cut into fixed pieces, the chunks and the
//! suffix, each its own gzip member with zero times, joined in order: concatenated members are
//! one gzip stream (RFC 1952). The chunks and pieces depend on the design and the constants
//! here only, so the bytes are the same at any thread count.
//!
//! Memory: a batch holds `threads * BATCH_PER_THREAD` chunk outputs (at most about 4.7 MiB
//! each, 0.3 MiB for wires), the prefix (the copied cell structures) and the cell stream
//! files; nothing grows with the number of rows.

use std::io::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_gds::{CellFile, CellLib};
use sc_io::gds::{ChunkStats, Stream, used_masters, used_vias};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(WriteGdsCmd));
}

/// Chunks that each thread has in flight in a batch.
const BATCH_PER_THREAD: usize = 2;

/// The bytes of the prefix in one gzip member.
const PIECE: usize = 1 << 20;

/// The rows of the used-master scan in one task.
const SCAN_ROWS: u32 = 1 << 16;

/// The parameters of `io.write_gds`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteGdsParams {
    /// The stream file to write. A name that ends in `.gz` (for example `top.gds.gz`) is gzip
    /// compressed, any other name is a plain `.gds` stream.
    pub out: String,
    /// The layer map: a `KLayout` technology file whose `lefdef` reader options give the
    /// `layer_map` string and the suffix of each purpose (wires, via shapes, pins, labels). The
    /// technology files of the sky130 and ASAP7 platforms of OpenROAD-flow-scripts are read as
    /// they are. There is no default.
    pub layer_map: String,
    /// The stream files of the standard cells and macros. Their structures are copied into the
    /// output, with what they place, so that it is self-contained. There is no default.
    pub cells: Vec<String>,
    /// The name of the top structure and of the library. Default: the name of the top module
    /// of the design.
    #[serde(default)]
    pub top: Option<String>,
}

/// The output of `io.write_gds`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GdsWritten {
    /// The file written.
    pub out: String,
    /// The size of the file in bytes.
    pub bytes: u64,
    /// The cell structures copied from the cell stream files, with what they place.
    pub cell_structures: u64,
    /// The structure references of cell instances.
    pub instances: u64,
    /// The boundaries of route segments.
    pub wires: u64,
    /// The structure references of vias.
    pub vias: u64,
    /// The boundaries of I/O pins (each has a label).
    pub pins: u64,
    /// The chunks the top structure was encoded in.
    pub chunks: u64,
}

struct WriteGdsCmd;

impl Command<Ctx> for WriteGdsCmd {
    type Params = WriteGdsParams;
    type Output = GdsWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_gds",
            "Write the design as a GDSII stream",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["layer_map", "cells"],
        )
        .with_description(
            "Writes the placed and routed flat design as a GDSII stream (Calma GDSII Stream Format, release 6.0) for layout verification and mask data.\n\n\
            The top structure has one structure reference for each placed instance (fillers, decap and tap cells included, with the orientation as reflection and angle), a boundary for each route segment at its DEF width and extensions (special wiring too), a reference to one structure for each via definition for each via, the die outline on the outline layer of the layer map when it names one, and the shape and the text label of each I/O pin on the pin and label layers.\n\n\
            The layer map is a KLayout technology file; the structures of the cells come from the stream files in `cells` and are copied with the structures they place, so the output is self-contained. A cell with no structure is `GDS0005`, a layer or purpose with no entry `GDS0004`, other database units than the design's `GDS0007`.\n\n\
            A name that ends in `.gz` is written as gzip. Each part is compressed as its own member with zero times, so the file is the same at any thread count. The command changes no design state; the file is written under a temporary name and moved into place when it is complete.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write a placed design with stand-in cell structures",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "gds"
command = "io.write_gds"
params = { out = "out/help/flat.gds.gz", layer_map = "crates/sc-io/testdata/gds/sky130hd.lyt", cells = ["out/help/hd-cells.gds"] }
"#,
            ),
        ]})
        .with_see_also(&["io.write_def", "io.read_def"])
        .with_diagnostics(&[
            "GDS0001", "GDS0002", "GDS0003", "GDS0004", "GDS0005", "GDS0006", "GDS0007", "GDS0008",
            "GDS0009", "GDS0010", "GDS0011", "GDS0012", "GDS0013", "IO0002",
        ])
        .with_outputs(&["out"])
        .with_plain_strings(&["top"])
        .with_facts(&[Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteGdsParams) -> Result<GdsWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let top = p.top.clone().unwrap_or_else(|| {
            d.top
                .map(|m| {
                    sc_core::names::NameLookup::name(d, *d.modules.name.get(m.raw())).to_owned()
                })
                .unwrap_or_default()
        });
        let text = std::fs::read_to_string(&p.layer_map)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {}: {e}", p.layer_map)))?;
        let (map, notes) = match sc_gds::read_layer_map(&text, &p.layer_map) {
            Ok(r) => r,
            Err(ds) => return Err(fail(ctx, ds, "reading the layer map")),
        };
        for n in notes {
            ctx.env.emit(n);
        }
        let files = sc_kernel::try_map(&p.cells, |_, path| {
            let bytes = std::fs::read(path)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {path}: {e}")))?;
            CellFile::scan(path, bytes)
        })?;
        let cells = match CellLib::new(files) {
            Ok(c) => c,
            Err(ds) => return Err(fail(ctx, ds, "indexing the cell stream files")),
        };
        let chunks = (d.insts.len().div_ceil(SCAN_ROWS)) as usize;
        let lists = sc_kernel::map_range(chunks, |c| {
            let lo = u32::try_from(c).unwrap_or(u32::MAX) * SCAN_ROWS;
            used_masters(d, lo..(lo + SCAN_ROWS).min(d.insts.len()))
        });
        let mut used: Vec<u32> = lists.into_iter().flatten().collect();
        used.sort_unstable();
        used.dedup();
        let via_chunks = (d.vias.len().div_ceil(SCAN_ROWS)) as usize;
        let via_lists = sc_kernel::map_range(via_chunks, |c| {
            let lo = u32::try_from(c).unwrap_or(u32::MAX) * SCAN_ROWS;
            used_vias(d, lo..(lo + SCAN_ROWS).min(d.vias.len()))
        });
        let mut used_via: Vec<sc_io::gds::ViaUse> = via_lists.into_iter().flatten().collect();
        used_via.sort_unstable();
        used_via.dedup();
        let supply: Vec<sc_core::id::NetId> = sc_floorplan::pdn::supply::supply_pins(d)?
            .into_iter()
            .map(|s| s.net)
            .collect();
        let stream = match Stream::new(d, &map, &cells, &used, &used_via, &top, &supply) {
            Ok(s) => s,
            Err(ds) => return Err(fail(ctx, ds, "planning the stream")),
        };
        let gz = std::path::Path::new(&p.out)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gz"));
        let tmp = format!("{}.partial", p.out);
        let result = write_stream(&stream, gz, &tmp);
        let (stats, bytes) = match result {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        std::fs::rename(&tmp, &p.out)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        if stats.skipped_pins > 0 {
            ctx.env.emit(Diagnostic::new(
                sc_io::gds::GDS0011,
                format!(
                    "{} I/O pins have no layer or no placement and are not written",
                    stats.skipped_pins
                ),
            ));
        }
        Ok(GdsWritten {
            out: p.out,
            bytes,
            cell_structures: structure_count(&stream),
            instances: stats.insts,
            wires: stats.wires,
            vias: stats.vias,
            pins: stats.pins,
            chunks: stream.chunks() as u64,
        })
    }
}

/// The structures of the prefix: the copied cells, the vias and the top.
fn structure_count(s: &Stream) -> u64 {
    sc_io::gds::write::structure_names(s.prefix()).len() as u64
}

/// One gzip member of `data` with zero times.
fn gzip_member(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut e = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::fast());
    e.write_all(data)?;
    e.finish()
}

/// Writes the stream to `path` (gzip members when `gz`) and returns the counts and the size.
/// The command and the tests of the chunk order call it.
///
/// # Errors
/// `IO0002` when the file cannot be written, and the first error of a chunk in chunk order.
pub fn write_stream(s: &Stream, gz: bool, path: &str) -> Result<(ChunkStats, u64), Diagnostic> {
    let io = |e: std::io::Error| Diagnostic::new(IO0002, format!("cannot write {path}: {e}"));
    let file = std::fs::File::create(path).map_err(io)?;
    let mut w = std::io::BufWriter::with_capacity(1 << 20, file);
    let mut bytes = 0u64;
    let mut put = |w: &mut std::io::BufWriter<std::fs::File>, b: &[u8]| -> Result<(), Diagnostic> {
        bytes += b.len() as u64;
        w.write_all(b).map_err(io)
    };
    let batch = sc_kernel::threads() * BATCH_PER_THREAD;
    // The prefix, in fixed pieces.
    let prefix = s.prefix();
    let pieces = prefix.len().div_ceil(PIECE);
    for first in (0..pieces).step_by(batch) {
        let n = batch.min(pieces - first);
        let parts = sc_kernel::map_range(n, |k| {
            let at = (first + k) * PIECE;
            let piece = &prefix[at..(at + PIECE).min(prefix.len())];
            if gz {
                gzip_member(piece).map_err(io)
            } else {
                Ok(piece.to_vec())
            }
        });
        for part in parts {
            put(&mut w, &part?)?;
        }
    }
    // The top structure, chunk by chunk.
    let mut stats = ChunkStats::default();
    let total = s.chunks();
    for first in (0..total).step_by(batch) {
        let n = batch.min(total - first);
        let parts = sc_kernel::map_range(n, |k| {
            let mut buf = Vec::new();
            let st = s.encode(first + k, &mut buf)?;
            let out = if gz {
                gzip_member(&buf).map_err(io)?
            } else {
                buf
            };
            Ok::<_, Diagnostic>((out, st))
        });
        for part in parts {
            let (b, st) = part?;
            stats.add(&st);
            put(&mut w, &b)?;
        }
    }
    let suffix = s.suffix();
    put(
        &mut w,
        &if gz {
            gzip_member(&suffix).map_err(io)?
        } else {
            suffix
        },
    )?;
    w.flush().map_err(io)?;
    Ok((stats, bytes))
}
