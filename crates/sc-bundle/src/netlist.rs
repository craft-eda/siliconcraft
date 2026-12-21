//! The netlist part (`sc.place.netlist` v1): sizes, kinds, clusters, nets as CSR, pins.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::column::{ColumnEntry, ColumnWriter, Dtype, Registry, read_opt, read_req};
use crate::manifest::{self, expect_len, len_of};
use crate::{Diag, Hash, codes};

/// The format name of the netlist part.
pub const NETLIST_FORMAT: &str = "sc.place.netlist";
/// The format version of the netlist part.
pub const NETLIST_VERSION: u32 = 1;
/// The manifest file name of the netlist part.
pub const NETLIST_FILE: &str = "netlist.json";

/// Node kinds of `node_kind`.
pub mod kind {
    /// A standard cell (movable unless the floorplan fixes it).
    pub const CELL: u8 = 0;
    /// A macro.
    pub const MACRO: u8 = 1;
    /// A port (an I/O terminal).
    pub const PORT: u8 = 2;
}

/// The columns of the netlist part: name, dtype, required.
pub const NETLIST_COLUMNS: &[(&str, &str, bool)] = &[
    ("node_w", "i32", true),
    ("node_h", "i32", true),
    ("node_kind", "u8", true),
    ("node_cluster", "i32", true),
    ("net_start", "u64", true),
    ("pin_node", "u32", true),
    ("pin_dx", "i32", true),
    ("pin_dy", "i32", true),
    ("net_weight", "f32", false),
    ("node_name_start", "u64", false),
    ("node_name_bytes", "u8", false),
];

/// A cluster: the smallest hierarchy unit of the source, with its hierarchy path.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cluster {
    /// The name in the source.
    pub name: String,
    /// The hierarchy path, `/` separated.
    pub path: String,
}

/// The counts of a netlist part.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    /// Nodes.
    pub nodes: u64,
    /// Nets.
    pub nets: u64,
    /// Pins.
    pub pins: u64,
    /// Clusters.
    pub clusters: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NetlistManifest {
    format: String,
    version: u32,
    dbu_per_um: u32,
    counts: Counts,
    clusters: Vec<Cluster>,
    columns: BTreeMap<String, ColumnEntry>,
}

/// A netlist part read into memory, with every column checked (length and hash) and the
/// references checked (CSR, pin nodes, clusters, kinds).
pub struct Netlist {
    dir: PathBuf,
    dbu_per_um: u32,
    counts: Counts,
    clusters: Vec<Cluster>,
    columns: BTreeMap<String, ColumnEntry>,
    hash: Hash,
    node_w: Vec<i32>,
    node_h: Vec<i32>,
    node_kind: Vec<u8>,
    node_cluster: Vec<i32>,
    net_start: Vec<u64>,
    pin_node: Vec<u32>,
    pin_dx: Vec<i32>,
    pin_dy: Vec<i32>,
    net_weight: Option<Vec<f32>>,
}

/// The manifest of a netlist part without its columns: dbu, counts, clusters and the column
/// table, checked as [`Netlist::open`] checks them before it reads a column. It reads one
/// small file, so it suits a step that needs the hierarchy table and not the nets.
#[derive(Clone, Debug)]
pub struct NetlistHeader {
    dir: PathBuf,
    dbu_per_um: u32,
    counts: Counts,
    clusters: Vec<Cluster>,
    columns: BTreeMap<String, ColumnEntry>,
    hash: Hash,
}

/// The node columns of a netlist part, checked: sizes, kinds and clusters.
pub struct NodeColumns {
    /// Width per node.
    pub w: Vec<i32>,
    /// Height per node.
    pub h: Vec<i32>,
    /// Kind per node ([`kind`]).
    pub kind: Vec<u8>,
    /// Cluster per node, `-1` for none.
    pub cluster: Vec<i32>,
}

impl NetlistHeader {
    /// Reads and checks the manifest of the netlist part in `dir`; no column is read.
    ///
    /// # Errors
    ///
    /// A manifest that is not valid: format, column table, counts, clusters, `dbu_per_um`.
    pub fn read(dir: &Path) -> Result<NetlistHeader, Diag> {
        let path = dir.join(NETLIST_FILE);
        let (m, hash): (NetlistManifest, Hash) = manifest::read(&path)?;
        manifest::check_format(&path, &m.format, m.version, NETLIST_FORMAT, NETLIST_VERSION)?;
        manifest::check_columns(&m.columns, NETLIST_COLUMNS)?;
        let c = m.counts;
        count_usize(c.nodes, "node")?;
        count_usize(c.nets, "net")?;
        count_usize(c.pins, "pin")?;
        if c.nodes > u64::from(u32::MAX) {
            return Err(Diag::new(
                codes::COUNT_RANGE,
                format!("{} nodes do not fit the u32 `pin_node`", c.nodes),
            ));
        }
        if c.clusters != m.clusters.len() as u64 || c.clusters > i32::MAX as u64 {
            return Err(Diag::new(
                codes::MANIFEST_VALUE,
                format!(
                    "counts.clusters {} differs from the {} listed clusters or exceeds i32",
                    c.clusters,
                    m.clusters.len()
                ),
            ));
        }
        if m.dbu_per_um == 0 {
            return Err(Diag::new(codes::MANIFEST_VALUE, "dbu_per_um is 0"));
        }
        if c.nets == u64::MAX || c.nodes == u64::MAX {
            return Err(Diag::new(
                codes::COUNT_RANGE,
                "the node or net count leaves no room for its CSR",
            ));
        }
        Ok(NetlistHeader {
            dir: dir.to_path_buf(),
            dbu_per_um: m.dbu_per_um,
            counts: c,
            clusters: m.clusters,
            columns: m.columns,
            hash,
        })
    }

    /// Reads the node columns (`node_w`, `node_h`, `node_kind`, `node_cluster`) and checks
    /// the kinds and the cluster references.
    ///
    /// # Errors
    ///
    /// As [`Netlist::open`] for these columns.
    pub fn read_nodes(&self) -> Result<NodeColumns, Diag> {
        let (dir, cols, c) = (&self.dir, &self.columns, self.counts);
        // The four columns are read at once; an error is that of the first column in this
        // order, so it does not depend on the thread count.
        let ((w, h), (kinds, cluster)) = rayon::join(
            || {
                rayon::join(
                    || read_req::<i32>(dir, cols, "node_w", c.nodes),
                    || read_req::<i32>(dir, cols, "node_h", c.nodes),
                )
            },
            || {
                rayon::join(
                    || read_req::<u8>(dir, cols, "node_kind", c.nodes),
                    || read_req::<i32>(dir, cols, "node_cluster", c.nodes),
                )
            },
        );
        let (w, h, kinds, cluster) = (w?, h?, kinds?, cluster?);
        let nc = i64::try_from(c.clusters).unwrap_or(i64::MAX);
        if let Some(bad) = cluster
            .par_iter()
            .position_first(|&k| k < -1 || i64::from(k) >= nc)
        {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("node {bad}: cluster {} out of range", cluster[bad]),
            ));
        }
        if let Some(bad) = w
            .par_iter()
            .zip(&h)
            .position_first(|(&x, &y)| x < 0 || y < 0)
        {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("node {bad}: size {} x {} is negative", w[bad], h[bad]),
            ));
        }
        if let Some(bad) = kinds.par_iter().position_first(|&k| k > kind::PORT) {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("node {bad}: kind {} is not 0, 1 or 2", kinds[bad]),
            ));
        }
        Ok(NodeColumns {
            w,
            h,
            kind: kinds,
            cluster,
        })
    }

    /// The directory of the part.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Database units per micron.
    #[must_use]
    pub fn dbu_per_um(&self) -> u32 {
        self.dbu_per_um
    }

    /// The counts.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// The clusters, in id order.
    #[must_use]
    pub fn clusters(&self) -> &[Cluster] {
        &self.clusters
    }

    /// The column table of the manifest.
    #[must_use]
    pub fn columns(&self) -> &BTreeMap<String, ColumnEntry> {
        &self.columns
    }

    /// The blake3 hash of `netlist.json`, which names the whole part.
    #[must_use]
    pub fn manifest_hash(&self) -> Hash {
        self.hash
    }
}

/// The optional node names: `start` has nodes + 1 entries into `bytes`. A name is bytes, in
/// no stated encoding.
pub struct NodeNames {
    /// Start of each name in `bytes`, nodes + 1 entries.
    pub start: Vec<u64>,
    /// The name bytes.
    pub bytes: Vec<u8>,
}

impl NodeNames {
    /// The name of node `i`, or `None` past the end.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<&[u8]> {
        let a = usize::try_from(*self.start.get(i)?).ok()?;
        let b = usize::try_from(*self.start.get(i + 1)?).ok()?;
        self.bytes.get(a..b)
    }
}

fn count_usize(n: u64, what: &str) -> Result<u64, Diag> {
    usize::try_from(n).map(|_| n).map_err(|_| {
        Diag::new(
            codes::COUNT_RANGE,
            format!("{what} count {n} too large for this host"),
        )
    })
}

impl Netlist {
    /// Opens and checks the netlist part in `dir`.
    ///
    /// # Errors
    ///
    /// Any code of this crate: a manifest that is not valid, a column whose length or hash
    /// differs, a reference out of range.
    #[allow(clippy::similar_names, reason = "the x and y offset columns")]
    pub fn open(dir: &Path) -> Result<Netlist, Diag> {
        let head = NetlistHeader::read(dir)?;
        let (c, cols) = (head.counts, &head.columns);
        // Every column is read at once (each hash also runs on all threads); an error is that
        // of the first column in this order, so it does not depend on the thread count.
        let ((nodes, net_start), (pin_node, (pin_dx, (pin_dy, net_weight)))) = rayon::join(
            || {
                rayon::join(
                    || head.read_nodes(),
                    || read_req::<u64>(dir, cols, "net_start", c.nets + 1),
                )
            },
            || {
                rayon::join(
                    || read_req::<u32>(dir, cols, "pin_node", c.pins),
                    || {
                        rayon::join(
                            || read_req::<i32>(dir, cols, "pin_dx", c.pins),
                            || {
                                rayon::join(
                                    || read_req::<i32>(dir, cols, "pin_dy", c.pins),
                                    || {
                                        read_opt::<f32>(dir, cols, "net_weight", |n| {
                                            expect_len("net_weight", n, c.nets)
                                        })
                                    },
                                )
                            },
                        )
                    },
                )
            },
        );
        let (nodes, net_start, pin_node, pin_dx, pin_dy, net_weight) =
            (nodes?, net_start?, pin_node?, pin_dx?, pin_dy?, net_weight?);
        let NetlistHeader {
            dbu_per_um,
            clusters,
            columns,
            hash,
            ..
        } = head;
        let cols = &columns;
        match (
            len_of(cols, "node_name_start"),
            len_of(cols, "node_name_bytes"),
        ) {
            (None, None) => {}
            (Some(n), Some(_)) => {
                expect_len("node_name_start", n, c.nodes + 1)?;
            }
            _ => {
                return Err(Diag::new(
                    codes::COLUMN_MISSING,
                    "`node_name_start` and `node_name_bytes` come together",
                ));
            }
        }
        check_csr("net_start", &net_start, c.pins)?;
        if let Some(bad) = net_weight.as_deref().and_then(|v| {
            v.par_iter()
                .position_first(|x| !(x.is_finite() && *x >= 0.0))
        }) {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("net {bad}: weight is not a number of 0 or more"),
            ));
        }
        let total = c.nodes;
        if let Some(bad) = pin_node
            .par_iter()
            .position_first(|&p| u64::from(p) >= total)
        {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("pin {bad}: node {} past the {total} nodes", pin_node[bad]),
            ));
        }
        let NodeColumns {
            w: node_w,
            h: node_h,
            kind: node_kind,
            cluster: node_cluster,
        } = nodes;
        Ok(Netlist {
            dir: dir.to_path_buf(),
            dbu_per_um,
            counts: c,
            clusters,
            columns,
            hash,
            node_w,
            node_h,
            node_kind,
            node_cluster,
            net_start,
            pin_node,
            pin_dx,
            pin_dy,
            net_weight,
        })
    }

    /// Reads the optional node names, checked like any column.
    ///
    /// # Errors
    ///
    /// As [`Netlist::open`]; also [`codes::COLUMN_VALUE`] for starts that decrease or do
    /// not end at the byte count.
    pub fn read_node_names(&self) -> Result<Option<NodeNames>, Diag> {
        let Some(bytes_entry) = self.columns.get("node_name_bytes") else {
            return Ok(None);
        };
        let start: Vec<u64> = read_req(
            &self.dir,
            &self.columns,
            "node_name_start",
            self.counts.nodes + 1,
        )?;
        let bytes: Vec<u8> =
            crate::column::read_column(&self.dir, "node_name_bytes", bytes_entry, bytes_entry.len)?;
        check_csr("node_name_start", &start, bytes.len() as u64)?;
        Ok(Some(NodeNames { start, bytes }))
    }

    /// The directory of the part.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// Number of nodes.
    #[must_use]
    pub fn nodes(&self) -> usize {
        self.node_w.len()
    }
    /// Number of nets.
    #[must_use]
    pub fn nets(&self) -> usize {
        self.net_start.len() - 1
    }
    /// Number of pins.
    #[must_use]
    pub fn pins(&self) -> usize {
        self.pin_node.len()
    }
    /// The counts of the manifest.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.counts
    }
    /// Database units per micron.
    #[must_use]
    pub fn dbu_per_um(&self) -> u32 {
        self.dbu_per_um
    }
    /// The clusters; `node_cluster` indexes them.
    #[must_use]
    pub fn clusters(&self) -> &[Cluster] {
        &self.clusters
    }
    /// The column entries of the manifest.
    #[must_use]
    pub fn columns(&self) -> &BTreeMap<String, ColumnEntry> {
        &self.columns
    }
    /// Width in N orientation.
    #[must_use]
    pub fn node_w(&self) -> &[i32] {
        &self.node_w
    }
    /// Height in N orientation.
    #[must_use]
    pub fn node_h(&self) -> &[i32] {
        &self.node_h
    }
    /// Kind, see [`kind`].
    #[must_use]
    pub fn node_kind(&self) -> &[u8] {
        &self.node_kind
    }
    /// Cluster index, -1 for none.
    #[must_use]
    pub fn node_cluster(&self) -> &[i32] {
        &self.node_cluster
    }
    /// CSR start of each net into the pins, nets + 1 entries.
    #[must_use]
    pub fn net_start(&self) -> &[u64] {
        &self.net_start
    }
    /// Node of each pin.
    #[must_use]
    pub fn pin_node(&self) -> &[u32] {
        &self.pin_node
    }
    /// Pin x offset from the lower-left corner of its node, N orientation.
    #[must_use]
    pub fn pin_dx(&self) -> &[i32] {
        &self.pin_dx
    }
    /// Pin y offset from the lower-left corner of its node, N orientation.
    #[must_use]
    pub fn pin_dy(&self) -> &[i32] {
        &self.pin_dy
    }
    /// Net weights; `None` means every weight is 1.
    #[must_use]
    pub fn net_weight(&self) -> Option<&[f32]> {
        self.net_weight.as_deref()
    }
    /// The blake3 hash of `netlist.json`, which names the whole part.
    #[must_use]
    pub fn manifest_hash(&self) -> Hash {
        self.hash
    }
}

/// Checks a CSR start column: starts at 0, never decreases, ends at `end`.
pub(crate) fn check_csr(name: &str, start: &[u64], end: u64) -> Result<(), Diag> {
    if start.first() != Some(&0) || start.last() != Some(&end) {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!(
                "column `{name}` runs from {:?} to {:?}, it must run from 0 to {end}",
                start.first(),
                start.last()
            ),
        ));
    }
    // The first decreasing entry, whatever the thread count.
    if let Some(bad) = start.par_windows(2).position_first(|w| w[1] < w[0]) {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!(
                "column `{name}`: entry {} decreases ({} then {})",
                bad + 1,
                start[bad],
                start[bad + 1]
            ),
        ));
    }
    Ok(())
}

/// Writes a netlist part: columns are streamed by [`NetlistWriter::column`], the manifest
/// is written last by [`NetlistWriter::finish`].
pub struct NetlistWriter {
    dir: PathBuf,
    dbu_per_um: u32,
    registry: Registry,
}

impl NetlistWriter {
    /// Starts a netlist part in `dir` (created if missing).
    ///
    /// # Errors
    ///
    /// [`codes::IO`] when the directory cannot be created; [`codes::MANIFEST_VALUE`] for a
    /// `dbu_per_um` of 0.
    pub fn create(dir: &Path, dbu_per_um: u32) -> Result<NetlistWriter, Diag> {
        if dbu_per_um == 0 {
            return Err(Diag::new(codes::MANIFEST_VALUE, "dbu_per_um is 0"));
        }
        std::fs::create_dir_all(dir)
            .map_err(|e| crate::column::io_err(dir, "cannot create", &e))?;
        Ok(NetlistWriter {
            dir: dir.to_path_buf(),
            dbu_per_um,
            registry: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Starts column `name` of `len` values. The writer may be moved to another thread.
    ///
    /// # Errors
    ///
    /// [`codes::NAME`], [`codes::IO`].
    pub fn column<T: Dtype>(&self, name: &str, len: u64) -> Result<ColumnWriter<T>, Diag> {
        ColumnWriter::create(&self.dir, name, len, self.registry.clone())
    }

    /// Writes a whole column at once.
    ///
    /// # Errors
    ///
    /// As [`ColumnWriter::finish`].
    pub fn column_all<T: Dtype>(&self, name: &str, values: &[T]) -> Result<ColumnEntry, Diag> {
        crate::column::write_all(&self.dir, name, values, &self.registry)
    }

    /// Checks the finished columns against the format and each other, and writes
    /// `netlist.json`. Returns its hash.
    ///
    /// # Errors
    ///
    /// [`codes::COLUMN_MISSING`], [`codes::COLUMN_DTYPE`], [`codes::COLUMN_LENGTH`],
    /// [`codes::COLUMN_UNKNOWN`], [`codes::COUNT_RANGE`], [`codes::IO`].
    pub fn finish(self, clusters: Vec<Cluster>) -> Result<Hash, Diag> {
        let columns = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        manifest::check_columns(&columns, NETLIST_COLUMNS)?;
        let get = |n: &str| len_of(&columns, n).unwrap_or(0);
        let nodes = get("node_w");
        let nets = get("net_start").checked_sub(1).ok_or_else(|| {
            Diag::new(
                codes::COLUMN_LENGTH,
                "`net_start` has no entry (it needs nets + 1)",
            )
        })?;
        let pins = get("pin_node");
        for n in ["node_h", "node_kind", "node_cluster"] {
            expect_len(n, get(n), nodes)?;
        }
        for n in ["pin_dx", "pin_dy"] {
            expect_len(n, get(n), pins)?;
        }
        if let Some(w) = len_of(&columns, "net_weight") {
            expect_len("net_weight", w, nets)?;
        }
        if let Some(s) = len_of(&columns, "node_name_start") {
            expect_len("node_name_start", s, nodes + 1)?;
        }
        if len_of(&columns, "node_name_start").is_some()
            != len_of(&columns, "node_name_bytes").is_some()
        {
            return Err(Diag::new(
                codes::COLUMN_MISSING,
                "`node_name_start` and `node_name_bytes` come together",
            ));
        }
        if nodes > u64::from(u32::MAX) || clusters.len() > i32::MAX as usize {
            return Err(Diag::new(
                codes::COUNT_RANGE,
                format!(
                    "{nodes} nodes or {} clusters exceed the index types",
                    clusters.len()
                ),
            ));
        }
        let m = NetlistManifest {
            format: NETLIST_FORMAT.to_owned(),
            version: NETLIST_VERSION,
            dbu_per_um: self.dbu_per_um,
            counts: Counts {
                nodes,
                nets,
                pins,
                clusters: clusters.len() as u64,
            },
            clusters,
            columns,
        };
        manifest::write(&self.dir.join(NETLIST_FILE), &m)
    }
}
