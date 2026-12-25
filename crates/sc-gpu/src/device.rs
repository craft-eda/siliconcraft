//! The device side: buffers, kernel launches and the reads back.

use cudarc::driver::sys::CUfunction_attribute::CU_FUNC_ATTRIBUTE_MAX_DYNAMIC_SHARED_SIZE_BYTES as MAX_SHARED;
use std::sync::Arc;

use cudarc::driver::{
    CudaContext, CudaFunction, CudaSlice, CudaStream, DevicePtr, DeviceRepr, DriverError,
    LaunchConfig, PushKernelArg,
};
use cudarc::nvrtc::Ptx;

use crate::{
    Congestion, DetourFlat, DetourNets, GpuError, PatternGrid, PatternNets, PatternRoutes,
    ROUTE_PER_PIN,
};

/// The kernels of `kernels/pattern.cu`, compiled by the build script.
const PATTERN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pattern.fatbin"));
/// The threads of a block.
const THREADS: u32 = 512;

impl From<DriverError> for GpuError {
    fn from(e: DriverError) -> GpuError {
        GpuError::Driver(e.to_string())
    }
}

/// `struct Grid` of `kernels/pattern.cu`, field for field; the pointers are device addresses.
#[repr(C)]
#[derive(Clone, Copy)]
struct Grid {
    l: i32,
    x: i32,
    y: i32,
    xy: i32,
    dir: i32,
    pad: i32,
    unit_wire: f64,
    unit_via: f64,
    capacity: u64,
    demand: u64,
    wcost: u64,
    vcost: u64,
    presum: u64,
    pre_demand: u64,
    timestamp: u64,
    x_edge_len: u64,
    y_edge_len: u64,
    idx2track: u64,
    short: u64,
    stats: u64,
    via_count: u64,
}

#[expect(unsafe_code, reason = "a plain value passed to a kernel by value")]
// SAFETY: `repr(C)` of integers and floats only, in the order and with the padding of
// `struct Grid` of `kernels/pattern.cu` (six `int`, then 8-byte fields).
unsafe impl DeviceRepr for Grid {}

fn present() -> Result<(), GpuError> {
    #[expect(
        unsafe_code,
        reason = "asks the loader whether the device library is there"
    )]
    // SAFETY: the call only tries to open the device library by its names and has no
    // other precondition.
    let there = unsafe { cudarc::driver::sys::is_culib_present() };
    if there {
        Ok(())
    } else {
        Err(GpuError::NoDevice(
            "the device library is not installed".into(),
        ))
    }
}

pub(crate) fn count() -> Result<usize, GpuError> {
    present()?;
    let n = CudaContext::device_count().map_err(|e| GpuError::NoDevice(e.to_string()))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

fn int(v: usize) -> i32 {
    // `check` bounds every count passed here by `i32::MAX`.
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// The kernels of the module, by what they do.
struct Kernels {
    wire_cost: CudaFunction,
    via_cost: CudaFunction,
    presum: CudaFunction,
    presum_int: CudaFunction,
    route: CudaFunction,
    edges: CudaFunction,
    vias: CudaFunction,
    score: CudaFunction,
    full_edges: CudaFunction,
    full_nets: CudaFunction,
    view: CudaFunction,
    wires: CudaFunction,
    fill_f64: CudaFunction,
    fill_i32: CudaFunction,
    dag_cost: CudaFunction,
    dag_road: CudaFunction,
    dag_tree: CudaFunction,
}

impl Kernels {
    /// Loads the module; `longest` is the cell count of the longest track, which sizes the
    /// shared memory of the two prefix-sum kernels.
    fn load(ctx: &Arc<CudaContext>, longest: usize) -> Result<Kernels, GpuError> {
        let module = ctx.load_module(Ptx::from_binary(PATTERN.to_vec()))?;
        let k = Kernels {
            wire_cost: module.load_function("update_wcost")?,
            via_cost: module.load_function("update_vcost")?,
            presum: module.load_function("compute_presum")?,
            presum_int: module.load_function("compute_presum_int")?,
            route: module.load_function("lshape_route")?,
            edges: module.load_function("commit_all_edge")?,
            vias: module.load_function("commit_via_demand")?,
            score: module.load_function("add_all_overflow_cost")?,
            full_edges: module.load_function("mark_overflow_edges")?,
            full_nets: module.load_function("mark_overflow_nets")?,
            view: module.load_function("congestion_view")?,
            wires: module.load_function("commit_wire_demand")?,
            fill_f64: module.load_function("fill_f64")?,
            fill_i32: module.load_function("fill_i32")?,
            dag_cost: module.load_function("detour_cost")?,
            dag_road: module.load_function("detour_road")?,
            dag_tree: module.load_function("detour_tree")?,
        };
        k.presum.set_attribute(MAX_SHARED, int(8 * longest))?;
        k.presum_int.set_attribute(MAX_SHARED, int(4 * longest))?;
        Ok(k)
    }
}

/// The device buffers of one call.
struct Buffers {
    cap: CudaSlice<f32>,
    demand: CudaSlice<f32>,
    wire_cost: CudaSlice<f32>,
    via_cost: CudaSlice<f32>,
    presum: CudaSlice<f64>,
    pre: CudaSlice<i32>,
    stamp: CudaSlice<i32>,
    columns: CudaSlice<i32>,
    rows: CudaSlice<i32>,
    tracks: CudaSlice<i32>,
    short: CudaSlice<f64>,
    stats: CudaSlice<f64>,
    via_count: CudaSlice<i32>,
    routes: CudaSlice<i32>,
    pin_start: CudaSlice<i32>,
    order: CudaSlice<i32>,
    node_start: CudaSlice<i32>,
    nodes: CudaSlice<i32>,
    parents: CudaSlice<i32>,
    dist: CudaSlice<f64>,
    from: CudaSlice<i32>,
    range: CudaSlice<i32>,
}

impl Buffers {
    fn new(
        stream: &Arc<CudaStream>,
        g: &PatternGrid<'_>,
        n: &PatternNets<'_>,
        tracks: &[i32],
        most_nodes: usize,
    ) -> Result<Buffers, GpuError> {
        let l = g.layers;
        let cells = l * g.nx * g.ny;
        let pins = usize::try_from(n.pin_start[n.order.len()]).unwrap_or(0);
        Ok(Buffers {
            cap: stream.clone_htod(g.capacity)?,
            demand: stream.alloc_zeros(cells)?,
            wire_cost: stream.alloc_zeros(cells)?,
            via_cost: stream.alloc_zeros(cells)?,
            presum: stream.alloc_zeros(cells)?,
            pre: stream.alloc_zeros(cells)?,
            stamp: stream.alloc_zeros(cells)?,
            columns: stream.clone_htod(g.x_len)?,
            rows: stream.clone_htod(g.y_len)?,
            tracks: stream.clone_htod(tracks)?,
            short: stream.clone_htod(g.overflow_weight)?,
            stats: stream.alloc_zeros(2 + l)?,
            via_count: stream.alloc_zeros(1)?,
            routes: stream.alloc_zeros(ROUTE_PER_PIN * pins)?,
            pin_start: stream.clone_htod(n.pin_start)?,
            order: stream.clone_htod(n.order)?,
            node_start: stream.clone_htod(n.node_start)?,
            nodes: stream.clone_htod(n.nodes)?,
            parents: stream.clone_htod(n.parents)?,
            dist: stream.alloc_zeros(most_nodes * l * l)?,
            from: stream.alloc_zeros(most_nodes * l * l)?,
            range: stream.alloc_zeros(n.nodes.len())?,
        })
    }

    /// The kernel view of the grid: the scalars and the addresses of the buffers.
    fn grid(&self, stream: &Arc<CudaStream>, g: &PatternGrid<'_>) -> Grid {
        Grid {
            l: int(g.layers),
            x: int(g.nx),
            y: int(g.ny),
            xy: int(g.nx.max(g.ny)),
            dir: i32::from(!g.first_along_x),
            pad: 0,
            unit_wire: g.unit_wire,
            unit_via: g.unit_via,
            capacity: self.cap.device_ptr(stream).0,
            demand: self.demand.device_ptr(stream).0,
            wcost: self.wire_cost.device_ptr(stream).0,
            vcost: self.via_cost.device_ptr(stream).0,
            presum: self.presum.device_ptr(stream).0,
            pre_demand: self.pre.device_ptr(stream).0,
            timestamp: self.stamp.device_ptr(stream).0,
            x_edge_len: self.columns.device_ptr(stream).0,
            y_edge_len: self.rows.device_ptr(stream).0,
            idx2track: self.tracks.device_ptr(stream).0,
            short: self.short.device_ptr(stream).0,
            stats: self.stats.device_ptr(stream).0,
            via_count: self.via_count.device_ptr(stream).0,
        }
    }
}

/// The launch shapes that do not depend on the batch.
struct Shapes {
    cell: LaunchConfig,
    /// One block per track, with 8 bytes of shared memory per cell of the longest track.
    track_wide: LaunchConfig,
    /// The same with 4 bytes per cell.
    track: LaunchConfig,
}

fn blocks(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX) / THREADS + 1
}

/// `v`, or one zero for an empty `v`: a device buffer has an entry.
fn or_one(v: &[i32]) -> &[i32] {
    if v.is_empty() { &[0] } else { v }
}

/// One thread per item.
fn per_item(items: usize) -> LaunchConfig {
    LaunchConfig {
        grid_dim: (blocks(items), 1, 1),
        block_dim: (THREADS, 1, 1),
        shared_mem_bytes: 0,
    }
}

/// Routes the nets at positions `from..to` of the order and commits their demand; `stamp`
/// is the number of the batch, from 1.
fn route_batch(
    stream: &Arc<CudaStream>,
    k: &Kernels,
    grid: &Grid,
    b: &mut Buffers,
    shapes: &Shapes,
    stamp: i32,
    (from, to): (usize, usize),
) -> Result<(), GpuError> {
    let (cnt, off) = (int(to - from), int(from));
    let one = 1_i32;
    let per_net = LaunchConfig {
        grid_dim: (blocks(to - from), 1, 1),
        block_dim: (THREADS, 1, 1),
        shared_mem_bytes: 0,
    };
    // The buffers behind `grid` have one entry per cell (the edge lengths, the tracks, the
    // weights and the statistics their own counts), which is what every kernel below
    // indexes them by; `crate::check` holds for the nets.
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: `update_wcost(Grid)`; it reads and writes cells of the grid only.
    unsafe {
        stream
            .launch_builder(&k.wire_cost)
            .arg(grid)
            .launch(shapes.cell)
    }?;
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: `update_vcost(Grid)`; it reads and writes cells of the grid only.
    unsafe {
        stream
            .launch_builder(&k.via_cost)
            .arg(grid)
            .launch(shapes.cell)
    }?;
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: `compute_presum(Grid)`, one block per entry of the track table, with
    // shared memory of 8 bytes per cell of the longest track.
    unsafe {
        stream
            .launch_builder(&k.presum)
            .arg(grid)
            .launch(shapes.track_wide)
    }?;
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: the argument list of `lshape_route`. `crate::check` gives: positions
    // `off..off + cnt` are in the order; the nodes of a net are cells or cells on layer
    // `l`; a parent is an earlier node; a net writes at most `ROUTE_PER_PIN` entries
    // per pin; `dist` and `from` hold `l * l` entries per node of the largest batch.
    unsafe {
        stream
            .launch_builder(&k.route)
            .arg(grid)
            .arg(&cnt)
            .arg(&off)
            .arg(&b.node_start)
            .arg(&b.nodes)
            .arg(&b.parents)
            .arg(&mut b.dist)
            .arg(&mut b.from)
            .arg(&mut b.range)
            .arg(&mut b.routes)
            .arg(&b.pin_start)
            .arg(&b.order)
            .arg(&stamp)
            .launch(per_net)
    }?;
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: `compute_presum_int(Grid, int *)` on a buffer of one entry per cell, with
    // shared memory of 4 bytes per cell of the longest track.
    unsafe {
        stream
            .launch_builder(&k.presum_int)
            .arg(grid)
            .arg(&mut b.pre)
            .launch(shapes.track)
    }?;
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: `commit_all_edge(Grid, int)`; it reads and writes cells of the grid only.
    unsafe {
        stream
            .launch_builder(&k.edges)
            .arg(grid)
            .arg(&stamp)
            .launch(shapes.cell)
    }?;
    stream.memset_zeros(&mut b.pre)?;
    #[expect(unsafe_code, reason = "kernel launch")]
    // SAFETY: the argument list of `commit_via_demand`; it reads the routes that
    // `lshape_route` wrote for the nets of this batch, whose entries are cells.
    unsafe {
        stream
            .launch_builder(&k.vias)
            .arg(grid)
            .arg(&cnt)
            .arg(&off)
            .arg(&b.order)
            .arg(&b.routes)
            .arg(&b.pin_start)
            .arg(&stamp)
            .arg(&one)
            .launch(per_net)
    }?;
    Ok(())
}

/// `struct Dag` of `kernels/pattern.cu`, field for field; device addresses.
#[repr(C)]
#[derive(Clone, Copy)]
struct Dag {
    nodes: u64,
    net: u64,
    slot_start: u64,
    par_start: u64,
    par_node: u64,
    par_slot: u64,
    level: u64,
    costs: u64,
    slot_cost: u64,
    slot_road: u64,
    best: u64,
    layer_out: u64,
    routes: u64,
    pin_acc_num: u64,
    failed: u64,
}

#[expect(unsafe_code, reason = "a plain value passed to a kernel by value")]
// SAFETY: `repr(C)` of 15 addresses, in the order of `struct Dag` of `kernels/pattern.cu`.
unsafe impl DeviceRepr for Dag {}

/// The cost of a node or slot that no route reaches (`INF` of the kernels).
const INF: f64 = 1e22;
/// The candidate of a slot that none took yet (`NO_ROAD` of the kernels).
const NO_ROAD: i32 = i32::MAX;

/// The device side of [`crate::Session`].
pub(crate) struct Session {
    stream: Arc<CudaStream>,
    k: Kernels,
    b: Buffers,
    grid: Grid,
    shapes: Shapes,
    batch_start: Vec<u32>,
    nets: usize,
    plane: usize,
    /// The number of the last batch committed.
    stamp: i32,
    /// 1 once a kernel dropped a route entry: the routes are then not to be read.
    failed: CudaSlice<i32>,
    spoilt: bool,
}

impl Session {
    pub(crate) fn open(
        device: usize,
        g: &PatternGrid<'_>,
        n: &PatternNets<'_>,
        most_nodes: usize,
    ) -> Result<Session, GpuError> {
        let devices = count()?;
        if device >= devices {
            return Err(GpuError::NoDevice(format!("device {device} of {devices}")));
        }
        let ctx = CudaContext::new(device)?;
        let stream = ctx.default_stream();
        let longest = g.nx.max(g.ny);
        let k = Kernels::load(&ctx, longest)?;
        let mut tracks = Vec::new();
        for layer in 0..g.layers {
            let along_x = (layer % 2 == 0) == g.first_along_x;
            for i in 0..if along_x { g.ny } else { g.nx } {
                tracks.push(int(layer * longest + i));
            }
        }
        let b = Buffers::new(&stream, g, n, &tracks, most_nodes)?;
        let grid = b.grid(&stream, g);
        let per_track = |bytes: usize| LaunchConfig {
            grid_dim: (u32::try_from(tracks.len()).unwrap_or(u32::MAX), 1, 1),
            block_dim: (THREADS, 1, 1),
            shared_mem_bytes: u32::try_from(bytes * longest).unwrap_or(u32::MAX),
        };
        let shapes = Shapes {
            cell: per_item(g.layers * g.nx * g.ny),
            track_wide: per_track(8),
            track: per_track(4),
        };
        let failed = stream.alloc_zeros(1)?;
        Ok(Session {
            stream,
            k,
            b,
            grid,
            shapes,
            batch_start: n.batch_start.to_vec(),
            nets: n.order.len(),
            plane: g.nx * g.ny,
            stamp: 0,
            failed,
            spoilt: false,
        })
    }

    fn usable(&self) -> Result<(), GpuError> {
        if self.spoilt {
            return Err(GpuError::Invalid(
                "the session dropped a route that did not fit its buffer".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn pattern(&mut self) -> Result<(), GpuError> {
        self.usable()?;
        for w in 0..self.batch_start.len() - 1 {
            let span = (
                self.batch_start[w] as usize,
                self.batch_start[w + 1] as usize,
            );
            self.stamp += 1;
            route_batch(
                &self.stream,
                &self.k,
                &self.grid,
                &mut self.b,
                &self.shapes,
                self.stamp,
                span,
            )?;
        }
        Ok(())
    }

    pub(crate) fn congestion(&mut self, threshold: i32, most: i32) -> Result<Congestion, GpuError> {
        self.usable()?;
        let (stream, k, grid) = (&self.stream, &self.k, &self.grid);
        let mut flags = stream.alloc_zeros::<i32>(self.nets)?;
        let mut view = stream.alloc_zeros::<f32>(self.plane)?;
        let count = int(self.nets);
        // `pre` is all zero between the batches; it holds the marks here and is zero after.
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `mark_overflow_edges(Grid, int *, int)` on a buffer of one entry per cell.
        unsafe {
            stream
                .launch_builder(&k.full_edges)
                .arg(grid)
                .arg(&mut self.b.pre)
                .arg(&threshold)
                .launch(self.shapes.cell)
        }?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `compute_presum_int(Grid, int *)` on a buffer of one entry per cell, with
        // shared memory of 4 bytes per cell of the longest track.
        unsafe {
            stream
                .launch_builder(&k.presum_int)
                .arg(grid)
                .arg(&mut self.b.pre)
                .launch(self.shapes.track)
        }?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: the argument list of `mark_overflow_nets`. `flags` has one entry per net;
        // the routes of a net are the count of its entries and pairs of cells, written by
        // the routing kernels inside the buffer of the net.
        unsafe {
            stream
                .launch_builder(&k.full_nets)
                .arg(grid)
                .arg(&count)
                .arg(&self.b.pre)
                .arg(&self.b.routes)
                .arg(&self.b.pin_start)
                .arg(&mut flags)
                .arg(&most)
                .launch(per_item(self.nets))
        }?;
        stream.memset_zeros(&mut self.b.pre)?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `congestion_view(Grid, float *)`; `view` has one entry per cell of the
        // plane, the cells one thread each.
        unsafe {
            stream
                .launch_builder(&k.view)
                .arg(grid)
                .arg(&mut view)
                .launch(per_item(self.plane))
        }?;
        Ok(Congestion {
            over: stream.clone_dtoh(&flags)?,
            worst: stream.clone_dtoh(&view)?,
        })
    }

    /// Takes the nets of the batch out of the demand, or puts them back.
    fn commit(
        &mut self,
        nets: &CudaSlice<i32>,
        cnt: i32,
        wires: bool,
        sign: i32,
    ) -> Result<(), GpuError> {
        let (zero, stamp) = (0_i32, self.stamp);
        let shape = per_item(usize::try_from(cnt).unwrap_or(0));
        if wires {
            #[expect(unsafe_code, reason = "kernel launch")]
            // SAFETY: the argument list of `commit_wire_demand`: `cnt` net ids below the net
            // count (`crate::check_detour`), whose routes are inside their buffers.
            unsafe {
                self.stream
                    .launch_builder(&self.k.wires)
                    .arg(&self.grid)
                    .arg(&cnt)
                    .arg(&zero)
                    .arg(nets)
                    .arg(&self.b.routes)
                    .arg(&self.b.pin_start)
                    .arg(&stamp)
                    .arg(&sign)
                    .launch(shape)
            }?;
        }
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: the argument list of `commit_via_demand`, as for the wires above.
        unsafe {
            self.stream
                .launch_builder(&self.k.vias)
                .arg(&self.grid)
                .arg(&cnt)
                .arg(&zero)
                .arg(nets)
                .arg(&self.b.routes)
                .arg(&self.b.pin_start)
                .arg(&stamp)
                .arg(&sign)
                .launch(shape)
        }?;
        Ok(())
    }

    fn fill_f64(&self, at: &mut CudaSlice<f64>, n: usize, v: f64) -> Result<(), GpuError> {
        let count = int(n);
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `fill_f64(double *, int, double)` writes the first `n` entries of a
        // buffer of at least `n`.
        unsafe {
            self.stream
                .launch_builder(&self.k.fill_f64)
                .arg(at)
                .arg(&count)
                .arg(&v)
                .launch(per_item(n))
        }?;
        Ok(())
    }

    fn fill_i32(&self, at: &mut CudaSlice<i32>, n: usize, v: i32) -> Result<(), GpuError> {
        let count = int(n);
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `fill_i32(int *, int, int)` writes the first `n` entries of a buffer of
        // at least `n`.
        unsafe {
            self.stream
                .launch_builder(&self.k.fill_i32)
                .arg(at)
                .arg(&count)
                .arg(&v)
                .launch(per_item(n))
        }?;
        Ok(())
    }

    pub(crate) fn detour(&mut self, d: &DetourNets<'_>, f: &DetourFlat) -> Result<(), GpuError> {
        self.usable()?;
        let stream = Arc::clone(&self.stream);
        let per = usize::try_from(self.grid.l).unwrap_or(0) + 1;
        let n = d.nodes.len();
        let slots = usize::try_from(f.slot_start[n]).unwrap_or(0);
        let cnt = int(d.nets.len());
        let nets = stream.clone_htod(d.nets)?;
        // The routes of the batch leave the demand under a stamp of their own.
        self.stamp += 1;
        self.commit(&nets, cnt, true, -1)?;
        self.stamp += 1;
        self.costs()?;
        let nodes = stream.clone_htod(d.nodes)?;
        let net = stream.clone_htod(&f.net)?;
        let slot_start = stream.clone_htod(&f.slot_start)?;
        let par_start = stream.clone_htod(d.parent_start)?;
        // A buffer of no entry cannot be made; a root alone has no parent.
        let par_node = stream.clone_htod(or_one(&f.parents))?;
        let par_slot = stream.clone_htod(or_one(d.parent_slot))?;
        let level = stream.clone_htod(&f.level)?;
        let mut costs = stream.alloc_zeros::<f64>(n * per)?;
        let mut slot_cost = stream.alloc_zeros::<f64>((slots * per).max(1))?;
        let mut slot_road = stream.alloc_zeros::<i32>((slots * per).max(1))?;
        let best = stream.alloc_zeros::<i32>((slots * per).max(1))?;
        let mut layer_out = stream.alloc_zeros::<i32>(n)?;
        self.fill_f64(&mut costs, n * per, INF)?;
        self.fill_f64(&mut slot_cost, slots * per, INF)?;
        self.fill_i32(&mut slot_road, slots * per, NO_ROAD)?;
        self.fill_i32(&mut layer_out, n, -1)?;
        let dag = Dag {
            nodes: nodes.device_ptr(&stream).0,
            net: net.device_ptr(&stream).0,
            slot_start: slot_start.device_ptr(&stream).0,
            par_start: par_start.device_ptr(&stream).0,
            par_node: par_node.device_ptr(&stream).0,
            par_slot: par_slot.device_ptr(&stream).0,
            level: level.device_ptr(&stream).0,
            costs: costs.device_ptr(&stream).0,
            slot_cost: slot_cost.device_ptr(&stream).0,
            slot_road: slot_road.device_ptr(&stream).0,
            best: best.device_ptr(&stream).0,
            layer_out: layer_out.device_ptr(&stream).0,
            routes: self.b.routes.device_ptr(&stream).0,
            pin_acc_num: self.b.pin_start.device_ptr(&stream).0,
            failed: self.failed.device_ptr(&stream).0,
        };
        let stamp = self.stamp;
        // What `crate::check_detour` gives for the kernels below: `level` holds every node
        // of the batch once, by depth; a parent is a node of the batch at a lower depth and
        // shares a row or a column with the node; a slot of a parent is one of its
        // `slot_start` range; a node is a cell or a cell on layer `l`; a node has at most
        // `MAX_SLOTS` slots; the nets are nets of the session. The buffers hold one value
        // per node or slot and layer, and one more per node or slot.
        for w in f.level_start.windows(2).rev() {
            let (shift, end) = (int(w[0]), int(w[1]));
            #[expect(unsafe_code, reason = "kernel launch")]
            // SAFETY: `detour_cost(Grid, Dag, int, int)` over the nodes of one depth; it
            // reads the slots of these nodes, which the deeper nodes wrote before, writes
            // their costs and lowers the costs of slots of their parents atomically.
            unsafe {
                stream
                    .launch_builder(&self.k.dag_cost)
                    .arg(&self.grid)
                    .arg(&dag)
                    .arg(&shift)
                    .arg(&end)
                    .launch(per_item(w[1] - w[0]))
            }?;
            #[expect(unsafe_code, reason = "kernel launch")]
            // SAFETY: `detour_road(Grid, Dag, int, int)` over the same nodes; it reads their
            // costs and lowers the candidates of slots of their parents atomically.
            unsafe {
                stream
                    .launch_builder(&self.k.dag_road)
                    .arg(&self.grid)
                    .arg(&dag)
                    .arg(&shift)
                    .arg(&end)
                    .launch(per_item(w[1] - w[0]))
            }?;
        }
        for w in f.level_start.windows(2) {
            let (shift, end) = (int(w[0]), int(w[1]));
            #[expect(unsafe_code, reason = "kernel launch")]
            // SAFETY: `detour_tree(Grid, Dag, int, int, int)` over the nodes of one depth; it
            // reads the layers of their parents, written at the depths before, and appends
            // to the routes of their nets only inside the buffer of the net (an entry
            // beyond it is dropped and sets `failed`).
            unsafe {
                stream
                    .launch_builder(&self.k.dag_tree)
                    .arg(&self.grid)
                    .arg(&dag)
                    .arg(&shift)
                    .arg(&end)
                    .arg(&stamp)
                    .launch(per_item(w[1] - w[0]))
            }?;
        }
        if stream.clone_dtoh(&self.failed)?[0] != 0 {
            // The count of a net may now be beyond its buffer: no kernel reads the routes
            // again.
            self.spoilt = true;
            return self.usable();
        }
        self.wires_in()?;
        self.commit(&nets, cnt, false, 1)
    }

    /// The wire and via costs and their prefix sums from the demand.
    fn costs(&mut self) -> Result<(), GpuError> {
        let (stream, k, grid) = (&self.stream, &self.k, &self.grid);
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `update_wcost(Grid)`; it reads and writes cells of the grid only.
        unsafe {
            stream
                .launch_builder(&k.wire_cost)
                .arg(grid)
                .launch(self.shapes.cell)
        }?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `update_vcost(Grid)`; it reads and writes cells of the grid only.
        unsafe {
            stream
                .launch_builder(&k.via_cost)
                .arg(grid)
                .launch(self.shapes.cell)
        }?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `compute_presum(Grid)`, one block per entry of the track table, with
        // shared memory of 8 bytes per cell of the longest track.
        unsafe {
            stream
                .launch_builder(&k.presum)
                .arg(grid)
                .launch(self.shapes.track_wide)
        }?;
        Ok(())
    }

    /// The wires that the routing kernels marked at their ends become demand.
    fn wires_in(&mut self) -> Result<(), GpuError> {
        let (stream, k, grid, stamp) = (&self.stream, &self.k, &self.grid, self.stamp);
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `compute_presum_int(Grid, int *)` on a buffer of one entry per cell, with
        // shared memory of 4 bytes per cell of the longest track.
        unsafe {
            stream
                .launch_builder(&k.presum_int)
                .arg(grid)
                .arg(&mut self.b.pre)
                .launch(self.shapes.track)
        }?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `commit_all_edge(Grid, int)`; it reads and writes cells of the grid only.
        unsafe {
            stream
                .launch_builder(&k.edges)
                .arg(grid)
                .arg(&stamp)
                .launch(self.shapes.cell)
        }?;
        stream.memset_zeros(&mut self.b.pre)?;
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<PatternRoutes, GpuError> {
        self.usable()?;
        #[expect(unsafe_code, reason = "kernel launch")]
        // SAFETY: `add_all_overflow_cost(Grid)`; it reads cells of the grid and adds to the
        // `2 + l` statistics.
        unsafe {
            self.stream
                .launch_builder(&self.k.score)
                .arg(&self.grid)
                .launch(self.shapes.cell)
        }?;
        self.stream.synchronize()?;
        let stats = self.stream.clone_dtoh(&self.b.stats)?;
        let vias = self.stream.clone_dtoh(&self.b.via_count)?;
        let routes = self.stream.clone_dtoh(&self.b.routes)?;
        Ok(PatternRoutes {
            routes,
            wire_length: stats[0],
            overflow_cost: stats[1],
            vias: i64::from(vias[0]),
        })
    }
}
