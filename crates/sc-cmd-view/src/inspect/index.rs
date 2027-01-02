//! The net index: for each net, the rows of its pins, ports, route segments and vias.
//!
//! The design has no such index (a net does not know its pins), so a query that starts from a
//! net would read every pin, segment and via row. The index is built once per design state, in
//! parallel (`craft_kernel::csr_from_pairs`, a counting sort), and gives the rows of one net in
//! time proportional to the rows themselves. The rows of a net are in ascending row order, the
//! order of the scan they replace, and the result is the same at any thread count.
//!
//! Memory: four u32 offset tables of one entry per net plus one u32 per entry (a live pin of a
//! live instance, a live port with a net, a live segment, a live via), so about 4 bytes per
//! entry and 16 bytes per net; a fifth table gives the I/O pins of each port (4 bytes per port
//! and per live I/O pin). The build holds the `(net, row)` pairs once more, 8 bytes per
//! entry, while it runs.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_db::{Csr, Design};
use rayon::prelude::*;

use super::{instance_live, module_live};

/// Rows per net: pins, ports, segments, vias. See the module doc.
#[derive(Debug, Default)]
pub struct NetIndex {
    pins: Csr<u32>,
    ports: Csr<u32>,
    segs: Csr<u32>,
    vias: Csr<u32>,
    /// The live I/O pins of each port (rows of the I/O pin table).
    io_pins: Csr<u32>,
    /// The row counts of the design it was built from, to check a later use against.
    rows: [u32; 4],
}

/// `(net, row)` of every row `f` accepts, in row order.
fn pairs(rows: u32, nets: u32, f: impl Fn(u32) -> Option<u32> + Sync) -> Vec<(u32, u32)> {
    (0..rows)
        .into_par_iter()
        .filter_map(|row| f(row).filter(|&net| net < nets).map(|net| (net, row)))
        .collect()
}

fn table(nets: u32, pairs: &[(u32, u32)]) -> Csr<u32> {
    // Fails only for more than u32::MAX pairs; every pair is a distinct u32 row of one table, so
    // that cannot happen and the empty table below is never returned for a valid design.
    craft_kernel::csr_from_pairs(nets as usize, pairs).unwrap_or_default()
}

fn row_of(csr: &Csr<u32>, net: u32) -> &[u32] {
    if (net as usize) < csr.rows() {
        csr.row(net as usize)
    } else {
        &[]
    }
}

impl NetIndex {
    /// Builds the index of `d`. Each table is built and its pairs dropped before the next, so
    /// the transient peak is the pairs of the largest table.
    #[must_use]
    pub fn build(d: &Design) -> NetIndex {
        let nets = d.nets.len();
        let pins = {
            let rows = pairs(d.pins.len(), nets, |row| {
                let live = *d.pins.alive.get(row) && instance_live(d, d.pins.inst.get(row).raw());
                d.pins
                    .net
                    .get(row)
                    .filter(|_| live)
                    .map(craft_core::id::NetId::raw)
            });
            table(nets, &rows)
        };
        let ports = {
            let rows = pairs(d.ports.len(), nets, |row| {
                let live = *d.ports.alive.get(row) && module_live(d, d.ports.module.get(row).raw());
                d.ports
                    .net_of(craft_core::id::PortId::new(row))
                    .filter(|_| live)
                    .map(craft_core::id::NetId::raw)
            });
            table(nets, &rows)
        };
        let segs = {
            let rows = pairs(d.segs.len(), nets, |row| {
                (*d.segs.alive.get(row)).then(|| d.segs.net.get(row).raw())
            });
            table(nets, &rows)
        };
        let vias = {
            let rows = pairs(d.vias.len(), nets, |row| {
                (*d.vias.alive.get(row)).then(|| d.vias.net.get(row).raw())
            });
            table(nets, &rows)
        };
        let io_pins = {
            let ports = d.ports.len();
            let rows = pairs(d.io_pins.len(), ports, |row| {
                (*d.io_pins.alive.get(row)).then(|| d.io_pins.port.get(row).raw())
            });
            table(ports, &rows)
        };
        NetIndex {
            pins,
            ports,
            segs,
            vias,
            io_pins,
            rows: Self::counts(d),
        }
    }

    fn counts(d: &Design) -> [u32; 4] {
        [d.pins.len(), d.ports.len(), d.segs.len(), d.vias.len()]
    }

    /// The live pins (rows of the pin table) on `net`, ascending.
    #[must_use]
    pub fn pins_of(&self, net: u32) -> &[u32] {
        row_of(&self.pins, net)
    }

    /// The live ports (rows of the port table) on `net`, ascending.
    #[must_use]
    pub fn ports_of(&self, net: u32) -> &[u32] {
        row_of(&self.ports, net)
    }

    /// The live route segments (rows) of `net`, ascending.
    #[must_use]
    pub fn segs_of(&self, net: u32) -> &[u32] {
        row_of(&self.segs, net)
    }

    /// The live vias (rows) of `net`, ascending.
    #[must_use]
    pub fn vias_of(&self, net: u32) -> &[u32] {
        row_of(&self.vias, net)
    }

    /// The live I/O pins (rows of the I/O pin table) of `port`, ascending.
    #[must_use]
    pub fn io_pins_of(&self, port: u32) -> &[u32] {
        row_of(&self.io_pins, port)
    }

    /// The memory the index holds, in bytes.
    #[must_use]
    pub fn bytes(&self) -> usize {
        [
            &self.pins,
            &self.ports,
            &self.segs,
            &self.vias,
            &self.io_pins,
        ]
        .iter()
        .map(|c| 4 * (c.offsets.len() + c.items.len()))
        .sum()
    }
}

/// An index built on first use. Concurrent first users wait for one build.
#[derive(Debug, Default)]
pub struct LazyNetIndex {
    cell: OnceLock<NetIndex>,
    builds: AtomicU32,
}

impl LazyNetIndex {
    /// The index of `d`, built by the first caller; later and concurrent callers get the same
    /// one. `d` must be the same design every time (checked by row counts in debug builds).
    ///
    /// The build runs on the rayon pool, and callers that arrive during it block. A caller that is
    /// itself a rayon worker can therefore starve the build and deadlock, so this must never be
    /// called from a pool thread (debug builds assert it). The server calls it from tokio's
    /// blocking threads, which are not rayon workers.
    pub fn get(&self, d: &Design) -> &NetIndex {
        #[allow(
            clippy::disallowed_methods,
            reason = "a guard against a deadlock, not a value that reaches a result"
        )]
        {
            debug_assert!(
                rayon::current_thread_index().is_none(),
                "LazyNetIndex::get called from a rayon worker"
            );
        }
        let index = self.cell.get_or_init(|| {
            self.builds.fetch_add(1, Ordering::SeqCst);
            NetIndex::build(d)
        });
        debug_assert_eq!(
            index.rows,
            NetIndex::counts(d),
            "another design than the built one"
        );
        index
    }

    /// How many times the index was built (0 before the first use, then 1).
    #[must_use]
    pub fn builds(&self) -> u32 {
        self.builds.load(Ordering::SeqCst)
    }
}
