//! The device kernels of the workspace and their host side: the two routing stages of
//! `InstantGR` (Xiao and others, TCAD 2026; BSD-3-Clause, `kernels/pattern.cu`), the L shapes
//! of every tree and the routes over a detour graph for the nets on congested edges.
//!
//! The crate holds the `unsafe` of the device calls. Every entry point checks the sizes and
//! the index ranges of its inputs against what the kernels read and write ([`check`]), so a
//! caller in safe code cannot make a kernel leave its buffers.
//!
//! The kernels are compiled by the build script when `SC_NVCC` names the kernel compiler. A
//! build without them, a host without the device library and a host without a device each
//! give their own [`GpuError`]; there is no CPU backend.

#[cfg(all(target_os = "linux", sc_gpu_kernels))]
mod device;

/// The entries of the route buffer per pin of a net.
pub const ROUTE_PER_PIN: usize = 27;
/// [`ROUTE_PER_PIN`] as the type of the pin counts.
const PER_PIN: i64 = 27;
/// The most layers the kernels hold.
pub const MAX_LAYERS: usize = 10;
/// The most child slots of a node of a detour graph.
pub const MAX_SLOTS: usize = 8;

/// Why a device call gave no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuError {
    /// The crate was built without `SC_NVCC`, or for a platform without the device library.
    NoKernels,
    /// The host has no device library or no device.
    NoDevice(String),
    /// An input the kernels cannot take: what is wrong.
    Invalid(String),
    /// The device library reported an error.
    Driver(String),
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuError::NoKernels => {
                f.write_str("this build has no device kernels (built without SC_NVCC)")
            }
            GpuError::NoDevice(s) => write!(f, "no device: {s}"),
            GpuError::Invalid(s) => write!(f, "input the kernels cannot take: {s}"),
            GpuError::Driver(s) => write!(f, "device library: {s}"),
        }
    }
}

impl std::error::Error for GpuError {}

/// The routing grid of the pattern kernels. A cell is `l * nx * ny + x * ny + y`; the value
/// of a cell on a layer along x is that of the edge to the cell at `x + 1`, on a layer along
/// y that of the edge to `y + 1`. Layers alternate their direction.
#[derive(Clone, Copy, Debug)]
pub struct PatternGrid<'a> {
    /// The layers, at most [`MAX_LAYERS`].
    pub layers: usize,
    /// The cells along x.
    pub nx: usize,
    /// The cells along y.
    pub ny: usize,
    /// Whether layer 0 runs along x.
    pub first_along_x: bool,
    /// The cost of one unit of wire length.
    pub unit_wire: f64,
    /// The cost of one via.
    pub unit_via: f64,
    /// The weight of the overflow cost per layer.
    pub overflow_weight: &'a [f64],
    /// The length of the edge from column `x` to `x + 1`: `nx - 1` values.
    pub x_len: &'a [i32],
    /// The length of the edge from row `y` to `y + 1`: `ny - 1` values.
    pub y_len: &'a [i32],
    /// The capacity per cell in tracks: `layers * nx * ny` values.
    pub capacity: &'a [f32],
}

/// The nets of the pattern kernels as flat trees, in batches of nets that share no cell.
#[derive(Clone, Copy, Debug)]
pub struct PatternNets<'a> {
    /// The first pin of each net and the pin count at the end: `nets + 1` values. The routes
    /// of net `n` start at `pin_start[n] * ROUTE_PER_PIN` of the route buffer.
    pub pin_start: &'a [i32],
    /// The nets in routing order: each net once.
    pub order: &'a [i32],
    /// The first position in `order` of each batch and the net count at the end.
    pub batch_start: &'a [u32],
    /// The first node of the net at each position of `order` and the node count at the end.
    pub node_start: &'a [i32],
    /// The nodes of the trees, depth first from the root: a cell, on layer `layers` for a
    /// node without a pin.
    pub nodes: &'a [i32],
    /// The parent of each node as an index into the nodes of its net; -1 for the root.
    pub parents: &'a [i32],
}

/// The routes of [`pattern_route`].
#[derive(Clone, Debug, PartialEq)]
pub struct PatternRoutes {
    /// Per net at `pin_start[n] * ROUTE_PER_PIN`: the count of entries used, this one
    /// included, then pairs of cells, the two ends of a wire or of a via stack.
    pub routes: Vec<i32>,
    /// The wire length in the units of the edge lengths.
    pub wire_length: f64,
    /// The overflow cost over all cells.
    pub overflow_cost: f64,
    /// The via levels.
    pub vias: i64,
}

fn invalid<T>(what: impl Into<String>) -> Result<T, GpuError> {
    Err(GpuError::Invalid(what.into()))
}

/// Checks that the kernels stay inside their buffers on `grid` and `nets`; the most nodes
/// of a batch.
///
/// # Errors
/// [`GpuError::Invalid`] with what is wrong.
pub fn check(grid: &PatternGrid<'_>, nets: &PatternNets<'_>) -> Result<usize, GpuError> {
    let (l, nx, ny) = (grid.layers, grid.nx, grid.ny);
    if l == 0 || l > MAX_LAYERS {
        return invalid(format!("{l} layers, the kernels hold 1 to {MAX_LAYERS}"));
    }
    if nx < 2 || ny < 2 {
        return invalid("a grid of fewer than 2 cells along an axis");
    }
    let plane = nx.checked_mul(ny);
    // A node on layer `layers` must still be an `i32`.
    let Some(cells) = plane
        .and_then(|p| p.checked_mul(l + 1))
        .filter(|&c| i32::try_from(c).is_ok())
        .map(|c| c / (l + 1) * l)
    else {
        return invalid("more cells than the kernels index");
    };
    if grid.capacity.len() != cells
        || grid.overflow_weight.len() != l
        || grid.x_len.len() != nx - 1
        || grid.y_len.len() != ny - 1
    {
        return invalid("a grid array of the wrong length");
    }
    let node_limit = i64::try_from(cells / l * (l + 1)).unwrap_or(i64::MAX);
    let count = nets.order.len();
    if nets.pin_start.len() != count + 1 || nets.node_start.len() != count + 1 {
        return invalid("pin_start and node_start need one value per net and one more");
    }
    if nets.pin_start.first() != Some(&0) || nets.node_start.first() != Some(&0) {
        return invalid("pin_start and node_start start at 0");
    }
    if nets.pin_start.windows(2).any(|w| w[1] <= w[0])
        || nets.node_start.windows(2).any(|w| w[1] <= w[0])
    {
        return invalid("a net without a pin or without a node");
    }
    let total_nodes = usize::try_from(nets.node_start[count]).unwrap_or(0);
    if nets.nodes.len() != total_nodes || nets.parents.len() != total_nodes {
        return invalid("nodes and parents do not match node_start");
    }
    let total_pins = usize::try_from(nets.pin_start[count]).unwrap_or(0);
    if total_pins
        .checked_mul(ROUTE_PER_PIN)
        .is_none_or(|n| i32::try_from(n).is_err())
    {
        return invalid("more pins than the route buffer indexes");
    }
    let mut seen = vec![false; count];
    for (pos, &net) in nets.order.iter().enumerate() {
        let Some(n) = usize::try_from(net).ok().filter(|&n| n < count) else {
            return invalid("a net id outside the nets");
        };
        if std::mem::replace(&mut seen[n], true) {
            return invalid("a net twice in the order");
        }
        let pins = i64::from(nets.pin_start[n + 1] - nets.pin_start[n]);
        let (a, b) = (nets.node_start[pos], nets.node_start[pos + 1]);
        // A node writes at most 8 entries after the count.
        if 8 * i64::from(b - a) + 1 > pins * PER_PIN {
            return invalid("a tree with more nodes than its route buffer holds");
        }
        let (a, b) = (
            usize::try_from(a).unwrap_or(0),
            usize::try_from(b).unwrap_or(0),
        );
        for (i, (&node, &par)) in nets.nodes[a..b].iter().zip(&nets.parents[a..b]).enumerate() {
            if node < 0 || i64::from(node) >= node_limit {
                return invalid("a node outside the grid");
            }
            let root = i == 0;
            if (root && par != -1) || (!root && usize::try_from(par).map_or(true, |p| p >= i)) {
                return invalid("a parent that is not an earlier node of the net");
            }
        }
    }
    let mut most = 0;
    let b = nets.batch_start;
    if b.first() != Some(&0) || b.last().map(|&e| e as usize) != Some(count) {
        return invalid("batch_start does not span the order");
    }
    for w in b.windows(2) {
        if w[1] <= w[0] {
            return invalid("an empty batch");
        }
        let n = nets.node_start[w[1] as usize] - nets.node_start[w[0] as usize];
        most = most.max(usize::try_from(n).unwrap_or(0));
    }
    Ok(most)
}

/// The devices of the host.
///
/// # Errors
/// [`GpuError::NoKernels`] for a build without kernels, [`GpuError::NoDevice`] for a host
/// without the device library.
pub fn device_count() -> Result<usize, GpuError> {
    #[cfg(all(target_os = "linux", sc_gpu_kernels))]
    {
        device::count()
    }
    #[cfg(not(all(target_os = "linux", sc_gpu_kernels)))]
    {
        Err(GpuError::NoKernels)
    }
}

/// What the device knows after the pattern stage about where the routes are too many.
#[derive(Clone, Debug, PartialEq)]
pub struct Congestion {
    /// Per net: 1 for a net whose wires cross more full edges than the bound given.
    pub over: Vec<i32>,
    /// Per cell of the plane (`x * ny + y`): the most demand over the capacity among the
    /// layers, 0 for none.
    pub worst: Vec<f32>,
}

/// The detour graphs of a batch of nets for [`Session::detour`]. A node is a cell, on layer
/// `layers` for a node without a pin. A node has child slots; each of its parents names the
/// slot of the parent that the node is one candidate for, and the route takes one candidate
/// per slot. A node and its parent share a row or a column.
#[derive(Clone, Copy, Debug)]
pub struct DetourNets<'a> {
    /// The nets of the batch: each once.
    pub nets: &'a [i32],
    /// The first node of each net of the batch and the node count at the end.
    pub node_start: &'a [i32],
    /// The nodes; the first node of a net is its root, the only one without a parent.
    pub nodes: &'a [i32],
    /// The child slots of each node, at most [`MAX_SLOTS`].
    pub slots: &'a [i32],
    /// The first parent of each node and the parent count at the end.
    pub parent_start: &'a [i32],
    /// The parents as indices into the nodes of the net: earlier nodes.
    pub parents: &'a [i32],
    /// The slot of the parent, parallel to `parents`.
    pub parent_slot: &'a [i32],
}

/// A batch of detour graphs as the kernels read it.
#[cfg_attr(
    not(all(target_os = "linux", sc_gpu_kernels)),
    expect(dead_code, reason = "read by the device side only")
)]
struct DetourFlat {
    /// The net of each node.
    net: Vec<i32>,
    /// The first slot of each node and the slot count at the end.
    slot_start: Vec<i32>,
    /// The parents as indices into the nodes of the batch.
    parents: Vec<i32>,
    /// The nodes by depth, and the first of each depth with the node count at the end.
    level: Vec<i32>,
    level_start: Vec<usize>,
}

/// The routes of a set of nets on a device, stage after stage: [`Session::pattern`] routes
/// every net, [`Session::congestion`] tells which nets to route again and
/// [`Session::detour`] routes a batch of them over its detour graphs.
pub struct Session {
    #[cfg(all(target_os = "linux", sc_gpu_kernels))]
    inner: device::Session,
    layers: usize,
    nx: usize,
    ny: usize,
    nets: usize,
    /// The detour batch that last held each net.
    seen: Vec<u32>,
    round: u32,
}

impl Session {
    /// Puts `grid` and `nets` on device `device`.
    ///
    /// # Errors
    /// [`GpuError`]: no kernels, no device, an input [`check`] refuses, or an error of the
    /// device library.
    pub fn open(
        device: usize,
        grid: &PatternGrid<'_>,
        nets: &PatternNets<'_>,
    ) -> Result<Session, GpuError> {
        let most = check(grid, nets)?;
        #[cfg(all(target_os = "linux", sc_gpu_kernels))]
        {
            Ok(Session {
                inner: device::Session::open(device, grid, nets, most)?,
                layers: grid.layers,
                nx: grid.nx,
                ny: grid.ny,
                nets: nets.order.len(),
                seen: vec![0; nets.order.len()],
                round: 0,
            })
        }
        #[cfg(not(all(target_os = "linux", sc_gpu_kernels)))]
        {
            let _ = (device, most);
            Err(GpuError::NoKernels)
        }
    }

    /// Routes the nets batch after batch: each tree edge an L shape, the layers by the
    /// program over the tree, against the demand of the batches before.
    ///
    /// # Errors
    /// An error of the device library.
    pub fn pattern(&mut self) -> Result<(), GpuError> {
        #[cfg(all(target_os = "linux", sc_gpu_kernels))]
        {
            self.inner.pattern()
        }
        #[cfg(not(all(target_os = "linux", sc_gpu_kernels)))]
        Err(GpuError::NoKernels)
    }

    /// The nets whose wires cross more than `most` edges with a demand within `threshold`
    /// tracks of the capacity or above, and the congestion of the plane.
    ///
    /// # Errors
    /// An error of the device library.
    pub fn congestion(&mut self, threshold: i32, most: i32) -> Result<Congestion, GpuError> {
        #[cfg(all(target_os = "linux", sc_gpu_kernels))]
        {
            self.inner.congestion(threshold, most)
        }
        #[cfg(not(all(target_os = "linux", sc_gpu_kernels)))]
        {
            let _ = (threshold, most);
            Err(GpuError::NoKernels)
        }
    }

    /// Takes the routes of the nets of `batch` out of the demand and routes each again over
    /// its detour graph: the cheapest choice of one candidate per slot and of the layers,
    /// against the demand of every other net.
    ///
    /// # Errors
    /// [`GpuError::Invalid`] for a batch the kernels cannot take or a route longer than the
    /// buffer of its net (the session gives no routes after that), or an error of the device
    /// library.
    pub fn detour(&mut self, batch: &DetourNets<'_>) -> Result<(), GpuError> {
        let flat = self.check_detour(batch)?;
        #[cfg(all(target_os = "linux", sc_gpu_kernels))]
        {
            self.inner.detour(batch, &flat)
        }
        #[cfg(not(all(target_os = "linux", sc_gpu_kernels)))]
        {
            let _ = flat;
            Err(GpuError::NoKernels)
        }
    }

    /// The routes.
    ///
    /// # Errors
    /// An error of the device library.
    pub fn finish(self) -> Result<PatternRoutes, GpuError> {
        #[cfg(all(target_os = "linux", sc_gpu_kernels))]
        {
            self.inner.finish()
        }
        #[cfg(not(all(target_os = "linux", sc_gpu_kernels)))]
        Err(GpuError::NoKernels)
    }

    fn check_detour(&mut self, d: &DetourNets<'_>) -> Result<DetourFlat, GpuError> {
        self.round += 1;
        check_detour(
            d,
            self.layers,
            self.nx,
            self.ny,
            &mut self.seen,
            self.round,
            self.nets,
        )
    }
}

/// The first slot of each node of the batch and the slot count at the end, after the checks
/// of the sizes of the arrays, of the nodes and of the slot counts.
fn detour_slots(batch: &DetourNets<'_>, layers: usize, plane: usize) -> Result<Vec<i32>, GpuError> {
    let count = batch.nodes.len();
    if batch.nets.is_empty() || batch.node_start.len() != batch.nets.len() + 1 {
        return invalid(
            "a detour batch needs a net, and node_start one value per net and one more",
        );
    }
    if batch.node_start[0] != 0
        || usize::try_from(batch.node_start[batch.nets.len()]) != Ok(count)
        || batch.node_start.windows(2).any(|w| w[1] <= w[0])
    {
        return invalid("node_start does not span the nodes, or a net has no node");
    }
    if batch.slots.len() != count || batch.parent_start.len() != count + 1 {
        return invalid("slots and parent_start do not match the nodes");
    }
    let links = batch.parents.len();
    if batch.parent_start[0] != 0
        || usize::try_from(batch.parent_start[count]) != Ok(links)
        || batch.parent_slot.len() != links
        || batch.parent_start.windows(2).any(|w| w[1] < w[0])
    {
        return invalid("parent_start does not span the parents");
    }
    // Per node or slot the kernels hold one value per layer and one more.
    let per = layers + 1;
    let fits = |v: usize| v.checked_mul(per).is_some_and(|v| i32::try_from(v).is_ok());
    let node_limit = i64::try_from(plane * per).unwrap_or(i64::MAX);
    let mut slot_start = Vec::with_capacity(count + 1);
    slot_start.push(0_i32);
    let mut total = 0_usize;
    for (&node, &slots) in batch.nodes.iter().zip(batch.slots) {
        if node < 0 || i64::from(node) >= node_limit {
            return invalid("a node of a detour graph outside the grid");
        }
        let Some(held) = usize::try_from(slots).ok().filter(|&s| s <= MAX_SLOTS) else {
            return invalid(format!(
                "a node with {slots} slots, the kernels hold {MAX_SLOTS}"
            ));
        };
        total += held;
        slot_start.push(i32::try_from(total).unwrap_or(i32::MAX));
    }
    if !fits(count) || !fits(total) {
        return invalid("a detour batch larger than the kernels index");
    }
    Ok(slot_start)
}

/// Checks that the kernels stay inside their buffers on `batch` of a session with `count`
/// nets, and gives the arrays the kernels read. `seen` holds per net the last `round` that
/// had it.
fn check_detour(
    batch: &DetourNets<'_>,
    layers: usize,
    nx: usize,
    ny: usize,
    seen: &mut [u32],
    round: u32,
    count: usize,
) -> Result<DetourFlat, GpuError> {
    let plane = nx * ny;
    let slot_start = detour_slots(batch, layers, plane)?;
    let nodes = batch.nodes.len();
    let rows = i32::try_from(ny).unwrap_or(i32::MAX);
    let cell = |node: i32| node % i32::try_from(plane).unwrap_or(i32::MAX);
    let mut net = vec![0_i32; nodes];
    let mut parents = Vec::with_capacity(batch.parents.len());
    let mut depth = vec![0_u32; nodes];
    let mut deepest = 0_u32;
    for (k, &id) in batch.nets.iter().enumerate() {
        let Some(id_at) = usize::try_from(id).ok().filter(|&i| i < count) else {
            return invalid("a net id outside the nets");
        };
        if std::mem::replace(&mut seen[id_at], round) == round {
            return invalid("a net twice in a detour batch");
        }
        let root = usize::try_from(batch.node_start[k]).unwrap_or(0);
        let end = usize::try_from(batch.node_start[k + 1]).unwrap_or(0);
        for i in root..end {
            net[i] = id;
            let from = usize::try_from(batch.parent_start[i]).unwrap_or(0);
            let to = usize::try_from(batch.parent_start[i + 1]).unwrap_or(0);
            if (i == root) != (from == to) {
                return invalid("the first node of a net, and no other, is without a parent");
            }
            let here = cell(batch.nodes[i]);
            for (&par, &slot) in batch.parents[from..to]
                .iter()
                .zip(&batch.parent_slot[from..to])
            {
                let above = usize::try_from(par)
                    .ok()
                    .map(|p| p + root)
                    .filter(|&p| p < i);
                let Some(above) = above else {
                    return invalid("a parent that is not an earlier node of the net");
                };
                if slot < 0 || slot >= batch.slots[above] {
                    return invalid("a slot that the parent does not have");
                }
                let there = cell(batch.nodes[above]);
                if here / rows != there / rows && here % rows != there % rows {
                    return invalid("a node that shares no row or column with its parent");
                }
                depth[i] = depth[i].max(depth[above] + 1);
                parents.push(i32::try_from(above).unwrap_or(i32::MAX));
            }
            deepest = deepest.max(depth[i]);
        }
    }
    let mut level_start = vec![0_usize; deepest as usize + 2];
    for &dep in &depth {
        level_start[dep as usize + 1] += 1;
    }
    for k in 1..level_start.len() {
        level_start[k] += level_start[k - 1];
    }
    let mut filled = level_start.clone();
    let mut level = vec![0_i32; nodes];
    for (i, &dep) in depth.iter().enumerate() {
        level[filled[dep as usize]] = i32::try_from(i).unwrap_or(i32::MAX);
        filled[dep as usize] += 1;
    }
    Ok(DetourFlat {
        net,
        slot_start,
        parents,
        level,
        level_start,
    })
}

/// Routes `nets` on `grid` on device `device` with the pattern stage alone
/// ([`Session::pattern`]).
///
/// # Errors
/// [`GpuError`]: no kernels, no device, an input [`check`] refuses, or an error of the
/// device library.
pub fn pattern_route(
    device: usize,
    grid: &PatternGrid<'_>,
    nets: &PatternNets<'_>,
) -> Result<PatternRoutes, GpuError> {
    let mut s = Session::open(device, grid, nets)?;
    s.pattern()?;
    s.finish()
}

#[cfg(test)]
mod tests;
