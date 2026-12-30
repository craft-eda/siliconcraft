//! Replays a camera route against a tile server and reports when the picture is complete.
//!
//! `tile-route URL [--rtt-ms N] [--mbit N] [--conns N] [--screen WxH] [--timeout-s N]
//! [--groups placement|all]` (the groups of tiles the view shows: the placement layers, or every
//! group of the archive, one message per tile)
//! where URL is `http://host:port` or `unix:/path`. The route is built in: fit, four zooms
//! toward a corner, pans at the finest level, four zooms out. Latency (`--rtt-ms`) and a
//! shared bandwidth (`--mbit`) are injected on top of the real transfer: a reply is released
//! at `max(real, issue + rtt, link free) + bytes / rate`.
//!
//! Per leg it reports the time until no hole is left (every needed tile or one of its
//! ancestors is cached) and until the view is sharp (every needed tile is cached or known
//! empty), plus requests and bytes.

#![allow(
    clippy::disallowed_methods,
    reason = "a bench client measures wall time and runs its own connection threads; it writes no archive"
)]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "byte, tile and millisecond counts are far below 2^52"
)]
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "one linear replay of the route with short names for the camera and the clock"
)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sc_tiles::http::{Conn, Target};
use sc_tiles::route::{legs, parse_meta};
use sc_tiles::{TileId, cover};

/// The allocator of the bench client.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

struct Opts {
    target: Target,
    rtt: Duration,
    mbit: f64,
    conns: usize,
    screen: (u32, u32),
    timeout: Duration,
    all_groups: bool,
}

/// A blob: its group and its tile.
type Key = (u16, TileId);

fn parse() -> Result<Opts, String> {
    let mut args = std::env::args().skip(1);
    let url = args.next().ok_or("usage: tile-route URL [options]")?;
    let mut o = Opts {
        target: Target::parse(&url).map_err(|e| e.to_string())?,
        rtt: Duration::ZERO,
        mbit: 0.0,
        conns: sc_tiles::http::CLIENT_CONNECTIONS,
        screen: (2048, 1536),
        timeout: Duration::from_secs(60),
        all_groups: false,
    };
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--rtt-ms" => {
                o.rtt = Duration::from_secs_f64(
                    val()?.parse::<f64>().map_err(|e| e.to_string())? / 1e3,
                );
            }
            "--mbit" => {
                o.mbit = val()?
                    .parse()
                    .map_err(|e: std::num::ParseFloatError| e.to_string())?;
            }
            "--groups" => {
                o.all_groups = match val()?.as_str() {
                    "placement" => false,
                    "all" => true,
                    other => return Err(format!("--groups takes placement or all, not {other}")),
                };
            }
            "--conns" => {
                o.conns = val()?
                    .parse()
                    .map_err(|e: std::num::ParseIntError| e.to_string())?;
            }
            "--timeout-s" => {
                o.timeout = Duration::from_secs(
                    val()?
                        .parse()
                        .map_err(|e: std::num::ParseIntError| e.to_string())?,
                );
            }
            "--screen" => {
                let v = val()?;
                let (w, h) = v.split_once('x').ok_or("--screen WxH")?;
                o.screen = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(o)
}

// ---- fetch pool ----

#[derive(Default)]
struct Queue {
    items: Vec<(u64, Key)>,
    stop: bool,
}

struct Shared {
    cache: Mutex<HashMap<Key, Option<usize>>>,
    inflight: Mutex<HashSet<Key>>,
    queue: Mutex<Queue>,
    cv: Condvar,
    link_free: Mutex<Instant>,
    requests: AtomicU64,
    bytes: AtomicU64,
    failed: AtomicBool,
}

fn release(shared: &Shared, o: &Opts, issued: Instant, bytes: usize) {
    if o.rtt.is_zero() && o.mbit <= 0.0 {
        return;
    }
    let arrive = issued + o.rtt;
    let mut link = shared
        .link_free
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let begin = arrive.max(*link);
    let dur = if o.mbit > 0.0 {
        Duration::from_secs_f64(bytes as f64 * 8.0 / (o.mbit * 1e6))
    } else {
        Duration::ZERO
    };
    let done = begin + dur;
    *link = done;
    drop(link);
    let now = Instant::now();
    if done > now {
        std::thread::sleep(done - now);
    }
}

fn worker(shared: &Shared, o: &Opts, cid: &str) {
    let mut conn: Option<Conn> = None;
    loop {
        // The most urgent blob and the other queued groups of its tile: one message.
        let (id, groups) = {
            let mut q = shared
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                if q.stop {
                    return;
                }
                if let Some(best) = (0..q.items.len()).min_by_key(|&i| q.items[i].0) {
                    let (_, (g, id)) = q.items.swap_remove(best);
                    let mut groups = vec![g];
                    let mut i = 0;
                    while i < q.items.len() {
                        if q.items[i].1.1 == id {
                            groups.push(q.items.swap_remove(i).1.0);
                        } else {
                            i += 1;
                        }
                    }
                    groups.sort_unstable();
                    break (id, groups);
                }
                q = shared
                    .cv
                    .wait(q)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let path = if let [g] = groups[..] {
            format!(
                "/v1/t/{cid}/{}/{}/{}/{}",
                sc_tiles::group_name(g),
                id.z,
                id.x,
                id.y
            )
        } else {
            format!(
                "/v1/t/{cid}/{}/{}/{}?g={}",
                id.z,
                id.x,
                id.y,
                sc_tiles::frames::groups_list(&groups)
            )
        };
        let issued = Instant::now();
        let mut reply = None;
        for _ in 0..2 {
            if conn.is_none() {
                conn = Conn::connect(&o.target).ok();
            }
            match conn.as_mut().map(|c| c.get(&path)) {
                Some(Ok(r)) => {
                    reply = Some(r);
                    break;
                }
                _ => conn = None,
            }
        }
        shared.requests.fetch_add(1, Ordering::Relaxed);
        // The size of each blob (`None` for an empty one) and the bytes on the wire.
        let sizes: Option<(Vec<Option<usize>>, usize)> = match &reply {
            Some(r) if r.status == 200 && groups.len() == 1 => {
                Some((vec![Some(r.body.len())], r.body.len()))
            }
            Some(r) if r.status == 204 && groups.len() == 1 => Some((vec![None], 0)),
            Some(r) if r.status == 200 => sc_tiles::frames::decode_frames(&r.body, &groups)
                .ok()
                .map(|v| (v.iter().map(|b| b.map(<[u8]>::len)).collect(), r.body.len())),
            _ => None,
        };
        let Some((sizes, wire)) = sizes else {
            shared.failed.store(true, Ordering::Relaxed);
            let mut inflight = shared
                .inflight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for g in &groups {
                inflight.remove(&(*g, id));
            }
            continue;
        };
        release(shared, o, issued, wire);
        shared.bytes.fetch_add(wire as u64, Ordering::Relaxed);
        {
            let mut cache = shared
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (g, size) in groups.iter().zip(&sizes) {
                cache.insert((*g, id), *size);
            }
        }
        let mut inflight = shared
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for g in &groups {
            inflight.remove(&(*g, id));
        }
    }
}

// ---- view logic ----

fn parent(t: TileId) -> Option<TileId> {
    (t.z > 0).then(|| TileId {
        z: t.z - 1,
        x: t.x / 2,
        y: t.y / 2,
    })
}

/// (no hole, sharp) of one needed tile.
fn tile_state(cache: &HashMap<Key, Option<usize>>, group: u16, t: TileId) -> (bool, bool) {
    let mut cur = Some(t);
    let mut no_hole = false;
    while let Some(c) = cur {
        match cache.get(&(group, c)) {
            Some(Some(_)) => {
                no_hole = true;
                if c == t {
                    return (true, true);
                }
            }
            Some(None) => return (true, true),
            None => {}
        }
        cur = parent(c);
    }
    (no_hole, false)
}

struct Leg {
    name: &'static str,
    z: u8,
    needed: usize,
    no_hole_ms: Option<f64>,
    sharp_ms: Option<f64>,
    requests: u64,
    bytes: u64,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[(((v.len() as f64) * p).ceil() as usize).clamp(1, v.len()) - 1]
}

fn main() {
    let o = match parse() {
        Ok(o) => Arc::new(o),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let t_connect = Instant::now();
    let meta = (|| {
        let mut c = Conn::connect(&o.target).ok()?;
        let r = c.get("/v1/meta").ok()?;
        if !o.rtt.is_zero() {
            std::thread::sleep(o.rtt);
        }
        parse_meta(std::str::from_utf8(&r.body).ok()?)
    })();
    let Some(meta) = meta else {
        eprintln!("cannot read /v1/meta");
        std::process::exit(1);
    };
    let shared = Arc::new(Shared {
        cache: Mutex::new(HashMap::new()),
        inflight: Mutex::new(HashSet::new()),
        queue: Mutex::new(Queue::default()),
        cv: Condvar::new(),
        link_free: Mutex::new(Instant::now()),
        requests: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        failed: AtomicBool::new(false),
    });
    let handles: Vec<_> = (0..o.conns)
        .map(|_| {
            let (s, o, cid) = (Arc::clone(&shared), Arc::clone(&o), meta.cid.clone());
            std::thread::spawn(move || worker(&s, &o, &cid))
        })
        .collect();

    let (sw, sh) = (f64::from(o.screen.0), f64::from(o.screen.1));
    let groups: Vec<u16> = if o.all_groups {
        meta.groups.clone()
    } else {
        vec![sc_tiles::PLACEMENT]
    };
    let mut results = Vec::new();
    for (n, cam) in legs(&meta, o.screen).iter().enumerate() {
        let start = if n == 0 { t_connect } else { Instant::now() };
        let (r0, b0) = (
            shared.requests.load(Ordering::Relaxed),
            shared.bytes.load(Ordering::Relaxed),
        );
        let view = [
            cam.c[0] - sw / 2.0 / cam.scale,
            cam.c[1] - sh / 2.0 / cam.scale,
            cam.c[0] + sw / 2.0 / cam.scale,
            cam.c[1] + sh / 2.0 / cam.scale,
        ];
        let (z, mut tiles) = cover(&meta.world, view, cam.scale);
        let ts = meta.world.tile_side(z) as f64;
        let centre = |t: &TileId| {
            let b = t.bounds(&meta.world);
            let (x, y) = (
                (b[0] as f64 + ts / 2.0) - cam.c[0],
                (b[1] as f64 + ts / 2.0) - cam.c[1],
            );
            x * x + y * y
        };
        tiles.sort_by(|a, b| centre(a).total_cmp(&centre(b)));
        let root = TileId { z: 0, x: 0, y: 0 };
        let want: HashSet<TileId> = tiles.iter().copied().chain([root]).collect();
        {
            // Drop queued requests that are no longer visible.
            let mut q = shared
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.items.retain(|(_, (_, t))| want.contains(t));
        }
        let mut leg = Leg {
            name: cam.name,
            z,
            needed: tiles.len(),
            no_hole_ms: None,
            sharp_ms: None,
            requests: 0,
            bytes: 0,
        };
        loop {
            let cache = shared
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut all_hole = true;
            let mut all_sharp = true;
            let mut add: Vec<(u64, Key)> = Vec::new();
            for g in &groups {
                for (rank, t) in tiles.iter().enumerate() {
                    let (nh, sh2) = tile_state(&cache, *g, *t);
                    all_hole &= nh;
                    all_sharp &= sh2;
                    if !nh {
                        add.push((0, (*g, root)));
                    }
                    if !sh2 {
                        add.push((1 + rank as u64, (*g, *t)));
                    }
                }
            }
            let ms = start.elapsed().as_secs_f64() * 1e3;
            if all_hole && leg.no_hole_ms.is_none() {
                leg.no_hole_ms = Some(ms);
            }
            if all_sharp {
                leg.sharp_ms = Some(ms);
                break;
            }
            if start.elapsed() > o.timeout || shared.failed.load(Ordering::Relaxed) {
                break;
            }
            {
                let mut inflight = shared
                    .inflight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut q = shared
                    .queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut seen: HashSet<Key> = q.items.iter().map(|i| i.1).collect();
                for (p, t) in add {
                    if cache.contains_key(&t) || inflight.contains(&t) || !seen.insert(t) {
                        continue;
                    }
                    inflight.insert(t);
                    q.items.push((p, t));
                }
                shared.cv.notify_all();
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        leg.requests = shared.requests.load(Ordering::Relaxed) - r0;
        leg.bytes = shared.bytes.load(Ordering::Relaxed) - b0;
        results.push(leg);
    }
    shared
        .queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .stop = true;
    shared.cv.notify_all();
    for h in handles {
        let _ = h.join();
    }

    let f = |v: Option<f64>| v.map_or("null".to_owned(), |x| format!("{x:.1}"));
    println!("{{");
    println!(
        "  \"rtt_ms\": {:.1}, \"mbit\": {:.1}, \"conns\": {}, \"screen\": \"{}x{}\",",
        o.rtt.as_secs_f64() * 1e3,
        o.mbit,
        o.conns,
        o.screen.0,
        o.screen.1
    );
    println!(
        "  \"first_picture_ms\": {},",
        f(results.first().and_then(|l| l.no_hole_ms))
    );
    println!(
        "  \"first_sharp_ms\": {},",
        f(results.first().and_then(|l| l.sharp_ms))
    );
    println!("  \"legs\": [");
    for (i, l) in results.iter().enumerate() {
        println!(
            "    {{\"leg\": {i}, \"kind\": \"{}\", \"z\": {}, \"tiles\": {}, \"no_hole_ms\": {}, \"sharp_ms\": {}, \"requests\": {}, \"bytes\": {}}}{}",
            l.name,
            l.z,
            l.needed,
            f(l.no_hole_ms),
            f(l.sharp_ms),
            l.requests,
            l.bytes,
            if i + 1 < results.len() { "," } else { "" }
        );
    }
    println!("  ],");
    let summary = |kinds: &[&str], pick: fn(&Leg) -> Option<f64>| {
        let mut v: Vec<f64> = results
            .iter()
            .skip(1)
            .filter(|l| kinds.contains(&l.name))
            .filter_map(pick)
            .collect();
        (pct(&mut v.clone(), 0.5), pct(&mut v, 0.95))
    };
    for (label, kinds) in [
        ("pan", &["pan"][..]),
        ("zoom", &["zoom_in", "zoom_out"][..]),
        ("all", &["pan", "zoom_in", "zoom_out"][..]),
    ] {
        let (a, b) = summary(kinds, |l| l.sharp_ms);
        let (c, d) = summary(kinds, |l| l.no_hole_ms);
        println!(
            "  \"{label}_sharp_ms\": {{\"p50\": {a:.1}, \"p95\": {b:.1}}}, \"{label}_no_hole_ms\": {{\"p50\": {c:.1}, \"p95\": {d:.1}}},"
        );
    }
    println!(
        "  \"total_requests\": {}, \"total_bytes\": {}, \"failed\": {}",
        shared.requests.load(Ordering::Relaxed),
        shared.bytes.load(Ordering::Relaxed),
        shared.failed.load(Ordering::Relaxed)
    );
    println!("}}");
}
