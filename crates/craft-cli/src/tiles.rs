//! `siliconcraft tiles`: build, serve and inspect tile pyramids.

use std::fmt::Write as _;
use std::io::BufWriter;
use std::path::Path;

use clap::ArgMatches;
use craft_api::diag::Diagnostic;
use serde_json::json;

use crate::{Io, required};

fn secs(d: std::time::Duration) -> f64 {
    d.as_secs_f64()
}

fn fail(io: &Io, code: craft_api::diag::Code, what: &str, e: impl std::fmt::Display) -> i32 {
    io.fail(Diagnostic::new(code, format!("{what}: {e}")))
}

fn archive_fail(io: &Io, path: &str, e: &sc_tiles::ArchiveError) -> i32 {
    let code = match e {
        sc_tiles::ArchiveError::Io(_) => sc_tiles::codes::TIL0001,
        sc_tiles::ArchiveError::Malformed(_) => sc_tiles::codes::TIL0002,
    };
    fail(io, code, &format!("cannot open the archive {path}"), e)
}

pub(super) fn build(args: &ArgMatches, io: &mut Io) -> i32 {
    let checkpoint = required(args, "checkpoint");
    let output = required(args, "output");
    let threads = args.get_one::<usize>("threads").copied().unwrap_or(0);
    let out_path = Path::new(&output);
    let scratch = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let t = Clock::start();
    let reader = match craft_db::checkpoint::Reader::open_copy(Path::new(&checkpoint), scratch) {
        Ok(r) => r,
        Err(e) => return io.fail(Diagnostic::from(e)),
    };
    let open = t.elapsed();
    let t = Clock::start();
    let db = match craft_db::Db::from_checkpoint(&reader, &sc_app::sections::section_registry()) {
        Ok(db) => db,
        Err(e) => return io.fail(Diagnostic::from(e)),
    };
    let load = t.elapsed();
    let design = db.snapshot().design;
    let pool = match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(p) => p,
        Err(e) => {
            return fail(
                io,
                craft_kernel::codes::POOL,
                "cannot start the thread pool",
                e,
            );
        }
    };
    let owned = match craft_mmap::OwnedWriter::create(out_path) {
        Ok(f) => f,
        Err(e) => return fail(io, sc_tiles::codes::TIL0004, "cannot create the output", e),
    };
    let mut w = BufWriter::with_capacity(1 << 20, owned);
    let opts = sc_tiles::BuildOptions::default();
    let report = pool.install(|| sc_tiles::build(&design, &mut w, &opts));
    let report = match report {
        Ok(r) => r,
        Err(e) => return fail(io, sc_tiles::codes::TIL0004, "cannot build the pyramid", e),
    };
    let published = w
        .into_inner()
        .map_err(|e| e.to_string())
        .and_then(|o| o.finish().map_err(|e| e.to_string()));
    if let Err(e) = published {
        return fail(io, sc_tiles::codes::TIL0004, "cannot write the output", e);
    }
    for d in report.diagnostics() {
        io.print(d);
    }
    let levels: Vec<_> = report
        .levels
        .iter()
        .map(|l| {
            json!({"z": l.z, "tiles": l.tiles, "raster_tiles": l.raster_tiles, "vector_tiles": l.vector_tiles})
        })
        .collect();
    let json = json!({
        "threads": threads,
        "world": {"origin": report.world.origin, "log2_side": report.world.log2_side, "zmax": report.world.zmax},
        "leaves": report.leaves,
        "entries": report.entries,
        "tiles": report.tiles,
        "levels": levels,
        "raster_blocks": report.raster_blocks.iter().map(|(l, n)| json!({l.to_string(): n})).collect::<Vec<_>>(),
        "total_bytes": report.total_bytes,
        "max_tile_bytes": report.max_tile_bytes,
        "p99_tile_bytes": report.p99_tile_bytes,
        "vector_from": report.vector_from.iter().map(|(l, z)| json!({l.to_string(): z})).collect::<Vec<_>>(),
        "rects": report.rects.iter().map(|(k, n)| json!({k.name(): n})).collect::<Vec<_>>(),
        "layers": report.layers.len(),
        "tech_layers": report.tech.len(),
        "zmax_start": report.zmax_start,
        "notes": report.notes.iter().map(|(k, v)| json!({*k: v})).collect::<Vec<_>>(),
        "seconds": {
            "checkpoint_open": secs(open),
            "checkpoint_load": secs(load),
            "enumerate": secs(report.enumerate),
            "bucket": secs(report.bucket),
            "tiles_wall": secs(report.tiles_wall),
            "encode_cpu": secs(report.encode_cpu),
            "downsample_cpu": secs(report.downsample_cpu),
            "write": secs(report.write),
            "build_total": secs(report.total),
        },
    });
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&json).unwrap_or_default()
    );
    match io.write_out(text.as_bytes()) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

pub(super) fn stats(args: &ArgMatches, io: &mut Io) -> i32 {
    let archive = required(args, "archive");
    let a = match sc_tiles::Archive::open(Path::new(&archive)) {
        Ok(a) => a,
        Err(e) => return archive_fail(io, &archive, &e),
    };
    let levels = match sc_tiles::stats(&a) {
        Ok(l) => l,
        Err(e) => return fail(io, sc_tiles::codes::TIL0003, "cannot decode a tile", e),
    };
    let mut text = String::from("level layer             vector   raster  raster+overlay\n");
    let meta = a.meta();
    let name = |l: &sc_tiles::Layer| match meta.tech.get(usize::from(l.tech)) {
        Some(t) if l.tech != sc_tiles::Layer::NONE => format!("{} {}", l.kind.name(), t.name),
        _ => l.kind.name().to_owned(),
    };
    for (z, row) in levels.iter().enumerate() {
        for (layer, c) in meta.layers.iter().zip(row) {
            if c.vector + c.raster + c.raster_overlay == 0 {
                continue;
            }
            let _ = writeln!(
                text,
                "{z:>5} {:<17}{:>8} {:>8} {:>15}",
                name(layer),
                c.vector,
                c.raster,
                c.raster_overlay
            );
        }
    }
    match io.write_out(text.as_bytes()) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

/// Wall-clock timer for the build report; the readings never reach the archive.
struct Clock(std::time::Instant);

impl Clock {
    #[allow(
        clippy::disallowed_methods,
        reason = "report timing only; never reaches the archive"
    )]
    fn start() -> Self {
        Self(std::time::Instant::now())
    }

    fn elapsed(&self) -> std::time::Duration {
        self.0.elapsed()
    }
}
