//! Measurements of resolve on a generated design, not run by default. `measure_write` writes a
//! netlist part of `SC_BLOCKS_NODES` nodes (default 10 million: cells of 64 clusters, a fixed
//! macro every 4096 nodes, one pin per node, two pins per net), a base floorplan part with 16
//! blocks and a constraint file that mirrors them, into `SC_BLOCKS_DIR`; `measure_resolve`
//! opens the parts and times `resolve` alone. Run each in its own process with the thread count
//! under test (`RAYON_NUM_THREADS`) and read the peak memory from the process
//! (`/usr/bin/time -v`); the design page `placement/blocks` has the numbers.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "synthetic values; a measurement reads the clock, the CPU time and the thread count"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use craft_core::geom::Orient;
use sc_blocks::Constraints;
use sc_bundle::{
    Block, BlockKind, Cluster, Floorplan, FloorplanHeader, FloorplanWriter, Netlist, NetlistWriter,
};

#[path = "../../../sc-bundle/tests/it/sampler.rs"]
mod sampler;

fn dir() -> PathBuf {
    PathBuf::from(std::env::var("SC_BLOCKS_DIR").expect("set SC_BLOCKS_DIR"))
}

fn nodes() -> u64 {
    std::env::var("SC_BLOCKS_NODES").map_or(10_000_000, |v| v.parse().expect("SC_BLOCKS_NODES"))
}

/// The values written at a time.
const BLOCK: u64 = 1 << 16;
/// The side of a tile of the 4 x 4 grid of blocks.
const TILE: i32 = 250_000;

/// The cluster of node `i`: 64 clusters, the first 16 are blocks.
fn cluster(i: u64) -> i32 {
    (i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as i32
}

/// The lower-left corner of the tile of block `k` (0 to 15).
fn tile(k: i32) -> (i32, i32) {
    ((k % 4) * TILE, (k / 4) * TILE)
}

#[test]
#[ignore = "a measurement: run with --run-ignored and SC_BLOCKS_DIR"]
fn measure_write() {
    let (n, d) = (nodes(), dir());
    let t = Instant::now();
    let w = NetlistWriter::create(&d.join("netlist"), 1000).unwrap();
    let mut cols = (
        w.column::<i32>("node_w", n).unwrap(),
        w.column::<i32>("node_h", n).unwrap(),
        w.column::<u8>("node_kind", n).unwrap(),
        w.column::<i32>("node_cluster", n).unwrap(),
        w.column::<u32>("pin_node", n).unwrap(),
        w.column::<i32>("pin_dx", n).unwrap(),
        w.column::<i32>("pin_dy", n).unwrap(),
    );
    let nets = n / 2;
    let mut ns = w.column::<u64>("net_start", nets + 1).unwrap();
    let mut start = 0;
    while start < n {
        let r = start..(start + BLOCK).min(n);
        let mac = |i: u64| i.is_multiple_of(4096);
        cols.0
            .extend(
                &r.clone()
                    .map(|i| if mac(i) { 2000 } else { 10 })
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        cols.1
            .extend(
                &r.clone()
                    .map(|i| if mac(i) { 1000 } else { 10 })
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        cols.2
            .extend(&r.clone().map(|i| u8::from(mac(i))).collect::<Vec<_>>())
            .unwrap();
        cols.3
            .extend(&r.clone().map(cluster).collect::<Vec<_>>())
            .unwrap();
        cols.4
            .extend(&r.clone().map(|i| i as u32).collect::<Vec<_>>())
            .unwrap();
        cols.5
            .extend(&r.clone().map(|i| (i % 7) as i32).collect::<Vec<_>>())
            .unwrap();
        cols.6
            .extend(&r.clone().map(|i| (i % 5) as i32).collect::<Vec<_>>())
            .unwrap();
        start = r.end;
    }
    let mut net = 0;
    while net <= nets {
        let hi = (net + BLOCK).min(nets + 1);
        ns.extend(&(net..hi).map(|k| (2 * k).min(n)).collect::<Vec<_>>())
            .unwrap();
        net = hi;
    }
    for c in [
        cols.0.finish(),
        cols.1.finish(),
        cols.3.finish(),
        cols.5.finish(),
        cols.6.finish(),
    ] {
        c.unwrap();
    }
    cols.2.finish().unwrap();
    cols.4.finish().unwrap();
    ns.finish().unwrap();
    let clusters = (0..64)
        .map(|k| Cluster {
            name: format!("c{k}"),
            path: format!("top/u{k}"),
        })
        .collect();
    let nh = w.finish(clusters).unwrap();
    write_base(&d, nh, n);
    // The constraints: the same blocks, mirrored, so every node of a block moves.
    let mut text = "format = \"sc.blocks\"\nversion = 1\n".to_owned();
    for k in 0..16 {
        let (x, y) = tile(k);
        let _ = write!(
            text,
            "[[block]]\npath = \"top/u{k}\"\nkind = \"soft\"\nat_um = [{}, {}]\nsize_um = [{t}, {t}]\norient = \"FN\"\n",
            f64::from(x) / 1000.0,
            f64::from(y) / 1000.0,
            t = f64::from(TILE) / 1000.0
        );
    }
    std::fs::write(d.join("blocks.toml"), text).unwrap();
    eprintln!(
        "measure_write: {n} nodes, {:.2} s",
        t.elapsed().as_secs_f64()
    );
}

/// The base floorplan part of `n` nodes for the netlist part of hash `nh`: the 16 blocks in N,
/// every node inside the tile of its cluster.
fn write_base(d: &Path, nh: sc_bundle::Hash, n: u64) {
    // The base part: the 16 blocks in N; every node inside its block's tile, the others anywhere.
    let blocks: Vec<Block> = (0..16)
        .map(|k| {
            let (x, y) = tile(k);
            Block {
                id: k as u32,
                path: format!("top/u{k}"),
                parent: None,
                master: None,
                orient: Orient::N,
                boxes: vec![[x, y, x + TILE, y + TILE]],
                kind: BlockKind::Soft,
                density_cap: None,
                routing: None,
            }
        })
        .collect();
    let header = FloorplanHeader {
        die: [0, 0, 4 * TILE, 4 * TILE],
        rows: None,
        blocks,
    };
    let f = FloorplanWriter::create(&d.join("base"), nh, header).unwrap();
    let mut fc = (
        f.column::<i32>("node_x", n).unwrap(),
        f.column::<i32>("node_y", n).unwrap(),
        f.column::<u8>("node_fixed", n).unwrap(),
        f.column::<u8>("node_orient", n).unwrap(),
        f.column::<u32>("node_box", n).unwrap(),
        f.column::<i32>("node_block", n).unwrap(),
    );
    let mut start = 0;
    while start < n {
        let r = start..(start + BLOCK).min(n);
        let at = |i: u64| {
            let k = cluster(i) % 16;
            let (x, y) = tile(k);
            let off = (i % 200_000) as i32;
            (x + off, y + (i / 7 % 200_000) as i32)
        };
        fc.0.extend(&r.clone().map(|i| at(i).0).collect::<Vec<_>>())
            .unwrap();
        fc.1.extend(&r.clone().map(|i| at(i).1).collect::<Vec<_>>())
            .unwrap();
        fc.2.extend(
            &r.clone()
                .map(|i| u8::from(i.is_multiple_of(4096)))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        fc.3.extend(
            &r.clone()
                .map(|i| if i.is_multiple_of(4096) { 2 } else { 0 })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        fc.4.extend(&vec![0u32; (r.end - r.start) as usize])
            .unwrap();
        fc.5.extend(&vec![-1i32; (r.end - r.start) as usize])
            .unwrap();
        start = r.end;
    }
    fc.0.finish().unwrap();
    fc.1.finish().unwrap();
    fc.2.finish().unwrap();
    fc.3.finish().unwrap();
    fc.4.finish().unwrap();
    fc.5.finish().unwrap();
    let mut boxes = vec![0, 0, 4 * TILE, 4 * TILE];
    for k in 0..16 {
        let (x, y) = tile(k);
        boxes.extend([x, y, x + TILE, y + TILE]);
    }
    f.column_all("box", &boxes).unwrap();
    f.finish().unwrap();
}

#[test]
#[ignore = "a measurement: run with --run-ignored and SC_BLOCKS_DIR"]
fn measure_resolve() {
    let d = dir();
    let c = Constraints::read(&d.join("blocks.toml")).unwrap();
    let net = Netlist::open(&d.join("netlist")).unwrap();
    let base = Floorplan::open(&d.join("base")).unwrap();
    let threads = rayon::current_num_threads();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let (r, wall, cpu, (one, busy)) = std::thread::scope(|sc| {
        let s = sc.spawn(|| sampler::sample(&stop));
        let c0 = sampler::cpu_ticks();
        let t = Instant::now();
        let r = sc_blocks::resolve(&c, &net, &base);
        let wall = t.elapsed().as_secs_f64();
        let cpu = (sampler::cpu_ticks() - c0) as f64 / 100.0;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        (r, wall, cpu, s.join().unwrap())
    });
    let r = r.map_err(|e| e.error.message).unwrap();
    eprintln!(
        "measure_resolve: {} nodes, {} oriented pins, {threads} threads, wall {wall:.3} s, cpu {cpu:.2} s, efficiency {:.2}, one thread busy {:.2} of {busy} samples",
        net.nodes(),
        r.pin_fix.0.len(),
        cpu / (wall * threads as f64),
        one as f64 / busy.max(1) as f64
    );
}
