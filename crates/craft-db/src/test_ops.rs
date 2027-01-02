//! A random-operation driver shared by the database tests.

use craft_api::fact::FactSet;
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{
    BlockageId, BusId, DpRegionId, GroupId, InstId, IoPinId, LayerId, ModuleId, NetId, PinId,
    PortId, RegionId, RowId, SegId, TrackId,
};
use proptest::prelude::*;

use crate::checkpoint::{CheckpointHash, read_owned, write};
use crate::db::Db;
use crate::ext::SectionRegistry;
use crate::libset::LibSet;
use crate::tables::{BlockageKind, BusKind, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir};
use crate::txn::Txn;

/// One step of a random session. The `u32` arguments pick targets and names.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    Module(u32),
    Inst(u32),
    Net(u32),
    Pin(u32),
    Connect(u32, Option<u32>),
    Place(u32, i32, i32),
    Delete(u32),
    DpRegion(u32),
    TagDpRegion(u32, Option<u32>),
    DissolveDpRegion(u32),
    MergeDpRegions(u32, u32),
    Commit,
    Drop,
    Undo,
    Redo,
    Compact,
    /// Commits the pending ops, writes a checkpoint, loads it, checks the copy equals the original and goes on with
    /// the copy. The undo history is gone, as after any load.
    Reload,
    Port(u32, Option<i8>, u8),
    ConnectPort(u32, Option<u32>),
    DeletePort(u32),
    Bus(u32, i8, i8, bool),
    DeleteBus(u32),
    NetBit(u32, Option<i8>),
    ConstNet(u32, bool),
    SetConstant(u32, Option<bool>),
    PinBit(u32, Option<i8>),
    SetTop(Option<u32>),
    SetDie(Option<Shape>),
    Row(u32, i32, i32, u32),
    DeleteRow(u32),
    Track(u32, bool, i32, u32, i32),
    DeleteTrack(u32),
    IoPin(u32),
    IoPinShape(u32, Option<u32>, Shape),
    PlaceIoPin(u32, i32, i32),
    DeleteIoPin(u32),
    Blockage(u8, Shape, u8, Option<u32>),
    DeleteBlockage(u32),
    Region(u32, u8),
    RegionRect(u32, Shape),
    DeleteRegion(u32),
    Group(u32, Option<u32>),
    SetInstGroup(u32, Option<u32>),
    DeleteGroup(u32),
    Seg(u32, u32, i32, i32, i32, i32, i32),
    /// A route shape that is not a plain wire: net, layer, form code, kind, status, shape
    /// code, corners and extension.
    RouteSeg(u32, u32, u8, bool, u8, u8, Shape, Option<i32>),
    DeleteSeg(u32),
    /// A via definition: name, fixed (with one rectangle) or generated, and a size.
    ViaDef(u32, bool, i32),
    DeleteViaDef(u32),
    /// A via: net, design definition or library via index, point, orientation code.
    Via(u32, Option<u32>, u32, i32, i32, u8),
    DeleteVia(u32),
    Gcell(bool, i32, u32, i32),
    DeleteGcell(u32),
    SetLibs(u32),
    /// `delete_nets` of the picked nets; most have a pin, a port or routing and are refused.
    DeleteNets(Vec<u32>),
    /// `set_inst_origin`: an instance and whether it becomes `Repair`.
    SetInstOrigin(u32, bool),
    /// `set_inst_keep`: an instance and the flag.
    SetInstKeep(u32, bool),
}

/// A rectangle as `(x, y, width, height)`. A negative size gives an inverted rectangle.
pub(crate) type Shape = (i32, i32, i32, i32);

fn rect((x, y, w, h): Shape) -> Rect {
    Rect {
        lo: Point { x, y },
        hi: Point { x: x + w, y: y + h },
    }
}

fn arb_shape() -> impl Strategy<Value = Shape> {
    (-20..20, -20..20, -2..30, -2..30)
}

/// A route segment on a net: mostly horizontal or vertical and wide enough, so most are
/// accepted; some are diagonal or too thin.
fn arb_seg() -> impl Strategy<Value = Op> {
    (
        any::<u32>(),
        any::<u32>(),
        -5..5,
        -5..5,
        -4..5,
        any::<bool>(),
        prop_oneof![9 => 1..5, 1 => -1..1],
        0..10u8,
    )
        .prop_map(|(n, l, ax, ay, d, horiz, w, bad)| {
            let (bx, by) = if horiz { (ax + d, ay) } else { (ax, ay + d) };
            let by = if bad == 0 { by + 1 } else { by };
            let bx = if bad == 0 { bx + 1 } else { bx };
            Op::Seg(n, l, ax, ay, bx, by, w)
        })
}

fn arb_bit() -> impl Strategy<Value = Option<i8>> {
    proptest::option::of(-3i8..4)
}

fn arb_new_ops() -> impl Strategy<Value = Op> {
    let opt = || proptest::option::of(any::<u32>());
    let a = prop_oneof![
        (any::<u32>(), arb_bit(), 0u8..3).prop_map(|(a, b, c)| Op::Port(a, b, c)),
        (any::<u32>(), opt()).prop_map(|(a, b)| Op::ConnectPort(a, b)),
        any::<u32>().prop_map(Op::DeletePort),
        (any::<u32>(), -3i8..4, -3i8..4, any::<bool>())
            .prop_map(|(a, b, c, d)| Op::Bus(a, b, c, d)),
        any::<u32>().prop_map(Op::DeleteBus),
        (any::<u32>(), arb_bit()).prop_map(|(a, b)| Op::NetBit(a, b)),
        (any::<u32>(), any::<bool>()).prop_map(|(a, b)| Op::ConstNet(a, b)),
        (any::<u32>(), proptest::option::of(any::<bool>()))
            .prop_map(|(a, b)| Op::SetConstant(a, b)),
        (any::<u32>(), arb_bit()).prop_map(|(a, b)| Op::PinBit(a, b)),
        opt().prop_map(Op::SetTop),
        proptest::option::of(arb_shape()).prop_map(Op::SetDie),
        (any::<u32>(), -9..9, -9..9, 0..5u32).prop_map(|(a, x, y, n)| Op::Row(a, x, y, n)),
        any::<u32>().prop_map(Op::DeleteRow),
    ];
    let b = prop_oneof![
        (any::<u32>(), any::<bool>(), -9..9, 0..5u32, -4..5)
            .prop_map(|(a, d, s, n, st)| Op::Track(a, d, s, n, st)),
        any::<u32>().prop_map(Op::DeleteTrack),
        any::<u32>().prop_map(Op::IoPin),
        (any::<u32>(), opt(), arb_shape()).prop_map(|(a, l, s)| Op::IoPinShape(a, l, s)),
        (any::<u32>(), -9..9, -9..9).prop_map(|(a, x, y)| Op::PlaceIoPin(a, x, y)),
        any::<u32>().prop_map(Op::DeleteIoPin),
        (0u8..4, arb_shape(), any::<u8>(), opt()).prop_map(|(k, s, d, l)| Op::Blockage(k, s, d, l)),
        any::<u32>().prop_map(Op::DeleteBlockage),
        (any::<u32>(), 0u8..4).prop_map(|(a, k)| Op::Region(a, k)),
        (any::<u32>(), arb_shape()).prop_map(|(a, s)| Op::RegionRect(a, s)),
        any::<u32>().prop_map(Op::DeleteRegion),
        (any::<u32>(), opt()).prop_map(|(a, r)| Op::Group(a, r)),
        (any::<u32>(), opt()).prop_map(|(a, g)| Op::SetInstGroup(a, g)),
        any::<u32>().prop_map(Op::DeleteGroup),
        arb_seg(),
        any::<u32>().prop_map(Op::DeleteSeg),
        any::<u32>().prop_map(Op::SetLibs),
    ];
    prop_oneof![a, b, arb_route_ops()]
}

/// The routing ops beyond plain wires: rectangles, virtual connections, extensions, vias,
/// via definitions and the gcell grid. Some values break a rule on purpose.
fn arb_route_ops() -> impl Strategy<Value = Op> {
    let opt = || proptest::option::of(any::<u32>());
    prop_oneof![
        (
            (any::<u32>(), any::<u32>(), 0u8..4, any::<bool>()),
            (0u8..5, 0u8..14, arb_shape(), proptest::option::of(-1..4)),
        )
            .prop_map(|((n, l, f, k), (st, sh, r, e))| Op::RouteSeg(n, l, f, k, st, sh, r, e)),
        (any::<u32>(), any::<bool>(), -1..4).prop_map(|(a, b, c)| Op::ViaDef(a, b, c)),
        any::<u32>().prop_map(Op::DeleteViaDef),
        (any::<u32>(), opt(), any::<u32>(), -9..9, -9..9, 0u8..9)
            .prop_map(|(n, d, l, x, y, o)| Op::Via(n, d, l, x, y, o)),
        any::<u32>().prop_map(Op::DeleteVia),
        (any::<bool>(), -9..9, 0..4u32, -1..9).prop_map(|(a, s, c, st)| Op::Gcell(a, s, c, st)),
        any::<u32>().prop_map(Op::DeleteGcell),
        proptest::collection::vec(any::<u32>(), 1..3).prop_map(Op::DeleteNets),
        (any::<u32>(), any::<bool>()).prop_map(|(a, r)| Op::SetInstOrigin(a, r)),
        (any::<u32>(), any::<bool>()).prop_map(|(a, k)| Op::SetInstKeep(a, k)),
    ]
}

/// Ops that create rows. Everything else needs a row to exist, so these come first: a net
/// for `Seg`, a port for `IoPin`, a region for `RegionRect`.
fn arb_build_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => any::<u32>().prop_map(Op::Module),
        3 => any::<u32>().prop_map(Op::Inst),
        5 => any::<u32>().prop_map(Op::Net),
        2 => any::<u32>().prop_map(Op::Pin),
        2 => (any::<u32>(), arb_bit()).prop_map(|(a, b)| Op::NetBit(a, b)),
        4 => (any::<u32>(), arb_bit(), 0u8..3).prop_map(|(a, b, c)| Op::Port(a, b, c)),
        1 => (any::<u32>(), -3i8..4, -3i8..4, any::<bool>())
            .prop_map(|(a, b, c, d)| Op::Bus(a, b, c, d)),
        3 => any::<u32>().prop_map(Op::IoPin),
        3 => (any::<u32>(), 0u8..4).prop_map(|(a, k)| Op::Region(a, k)),
        3 => (any::<u32>(), arb_shape()).prop_map(|(a, s)| Op::RegionRect(a, s)),
        2 => (any::<u32>(), proptest::option::of(any::<u32>())).prop_map(|(a, r)| Op::Group(a, r)),
        2 => (any::<u32>(), -9..9, -9..9, 0..5u32).prop_map(|(a, x, y, n)| Op::Row(a, x, y, n)),
        2 => (any::<u32>(), any::<bool>(), -9..9, 0..5u32, -4..5)
            .prop_map(|(a, d, s, n, st)| Op::Track(a, d, s, n, st)),
        2 => (0u8..4, arb_shape(), any::<u8>(), proptest::option::of(any::<u32>()))
            .prop_map(|(k, s, d, l)| Op::Blockage(k, s, d, l)),
        4 => arb_seg(),
        2 => proptest::option::of(any::<u32>()).prop_map(Op::SetTop),
    ]
}

/// A mix that builds rows, edits and deletes them, and commits often, so that most reloads
/// see every table in use. A reload writes a file, so it is rare.
pub(crate) fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => arb_build_op(),
        4 => arb_new_ops(),
        2 => arb_old_op(),
        4 => Just(Op::Commit),
        1 => Just(Op::Reload),
    ]
}

fn arb_old_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        any::<u32>().prop_map(Op::Module),
        any::<u32>().prop_map(Op::Inst),
        any::<u32>().prop_map(Op::Net),
        any::<u32>().prop_map(Op::Pin),
        (any::<u32>(), proptest::option::of(any::<u32>())).prop_map(|(a, b)| Op::Connect(a, b)),
        (any::<u32>(), -50..50, -50..50).prop_map(|(a, x, y)| Op::Place(a, x, y)),
        any::<u32>().prop_map(Op::Delete),
        any::<u32>().prop_map(Op::DpRegion),
        (any::<u32>(), proptest::option::of(any::<u32>())).prop_map(|(a, b)| Op::TagDpRegion(a, b)),
        any::<u32>().prop_map(Op::DissolveDpRegion),
        (any::<u32>(), any::<u32>()).prop_map(|(a, b)| Op::MergeDpRegions(a, b)),
        Just(Op::Commit),
        Just(Op::Drop),
        Just(Op::Undo),
        Just(Op::Redo),
        Just(Op::Compact),
    ]
}

/// Up to `max` random operations.
pub(crate) fn arb_ops(max: usize) -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(arb_op(), 0..=max)
}

/// The ops of the first model only, in their first weights, for tests that replay every
/// prefix (quadratic), where the new ops and their file I/O would dominate.
pub(crate) fn arb_ops_cheap(max: usize) -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(arb_old_op(), 0..=max)
}

fn name(k: u32) -> String {
    format!("n{}", k % 4)
}

/// Picks `k % len` as a raw ID, or `None` for an empty table.
fn pick(k: u32, len: u32) -> Option<u32> {
    k.checked_rem(len)
}

fn line<T: std::fmt::Display, E: std::fmt::Display>(r: Result<T, E>) -> String {
    match r {
        Ok(id) => id.to_string(),
        Err(e) => format!("err {e}"),
    }
}

/// Applies one pending op to the transaction and logs the result.
#[allow(clippy::too_many_lines, reason = "one arm per op")]
fn apply(txn: &mut Txn<'_>, op: &Op, log: &mut Vec<String>) {
    let design = txn.design();
    let (modules, insts, nets, pins, dp_regions) = (
        design.modules.len(),
        design.insts.len(),
        design.nets.len(),
        design.pins.len(),
        design.dp_regions.len(),
    );
    match *op {
        Op::Module(k) => log.push(txn.add_module(&name(k)).to_string()),
        Op::Inst(k) => {
            if let Some(m) = pick(k, modules) {
                let module = ModuleId::new(m);
                log.push(line(txn.add_inst(
                    crate::ROOT_SCOPE,
                    &name(k),
                    module,
                    MasterRef::Module(module),
                )));
            }
        }
        Op::Net(k) => {
            if let Some(m) = pick(k, modules) {
                log.push(line(txn.add_net(
                    crate::ROOT_SCOPE,
                    &name(k),
                    ModuleId::new(m),
                )));
            }
        }
        Op::Pin(k) => {
            if let Some(i) = pick(k, insts) {
                log.push(line(txn.add_pin(InstId::new(i), &name(k))));
            }
        }
        Op::Connect(pin, net) => {
            if let Some(p) = pick(pin, pins) {
                let net = net.and_then(|n| pick(n, nets)).map(NetId::new);
                let res = txn.connect(PinId::new(p), net);
                log.push(line(res.map(|()| "connect")));
            }
        }
        Op::Place(k, x, y) => {
            if let Some(i) = pick(k, insts) {
                let at = Point { x, y };
                let res = txn.place(InstId::new(i), at, Orient::N, PlaceStatus::Placed);
                log.push(line(res.map(|()| "place")));
            }
        }
        Op::Delete(k) => {
            if let Some(i) = pick(k, insts) {
                let res = txn.delete_inst(InstId::new(i));
                log.push(line(res.map(|()| "delete")));
            }
        }
        Op::DpRegion(k) => log.push(txn.add_dp_region(&name(k)).to_string()),
        Op::TagDpRegion(k, region) => {
            if let Some(i) = pick(k, insts) {
                let region = region
                    .and_then(|r| pick(r, dp_regions))
                    .map(DpRegionId::new);
                let res = txn.set_inst_dp_region(InstId::new(i), region);
                log.push(line(res.map(|()| "tag")));
            }
        }
        Op::DissolveDpRegion(k) => {
            if let Some(r) = pick(k, dp_regions) {
                let res = txn.dissolve_dp_region(DpRegionId::new(r));
                log.push(line(res.map(|note| note.message)));
            }
        }
        Op::MergeDpRegions(k, j) => {
            if let (Some(into), Some(from)) = (pick(k, dp_regions), pick(j, dp_regions)) {
                let res = txn.merge_dp_regions(DpRegionId::new(into), DpRegionId::new(from));
                log.push(line(res.map(|note| note.message)));
            }
        }
        Op::Port(k, bit, dir) => {
            if let Some(m) = pick(k, modules) {
                let dir = [PortDir::Input, PortDir::Output, PortDir::Inout][usize::from(dir % 3)];
                let res = txn.add_port(ModuleId::new(m), &name(k), bit.map(i32::from), dir);
                log.push(line(res));
            }
        }
        Op::ConnectPort(k, net) => {
            if let Some(p) = pick(k, txn.design().ports.len()) {
                let net = net.and_then(|n| pick(n, nets)).map(NetId::new);
                let res = txn.connect_port(PortId::new(p), net);
                log.push(line(res.map(|()| "connect_port")));
            }
        }
        Op::DeletePort(k) => {
            if let Some(p) = pick(k, txn.design().ports.len()) {
                log.push(line(
                    txn.delete_port(PortId::new(p)).map(|()| "delete_port"),
                ));
            }
        }
        Op::Bus(k, msb, lsb, net) => {
            if let Some(m) = pick(k, modules) {
                let kind = if net { BusKind::Net } else { BusKind::Port };
                let res = txn.add_bus(ModuleId::new(m), &name(k), msb.into(), lsb.into(), kind);
                log.push(line(res));
            }
        }
        Op::DeleteBus(k) => {
            if let Some(b) = pick(k, txn.design().buses.len()) {
                log.push(line(txn.delete_bus(BusId::new(b)).map(|()| "delete_bus")));
            }
        }
        Op::NetBit(k, bit) => {
            if let Some(m) = pick(k, modules) {
                let res = txn.add_net_bit(
                    crate::ROOT_SCOPE,
                    &name(k),
                    bit.map(i32::from),
                    ModuleId::new(m),
                );
                log.push(line(res));
            }
        }
        Op::ConstNet(k, value) => {
            if let Some(m) = pick(k, modules) {
                log.push(line(txn.add_const_net(ModuleId::new(m), value)));
            }
        }
        Op::SetConstant(k, value) => {
            if let Some(n) = pick(k, nets) {
                let res = txn.set_net_constant(NetId::new(n), value);
                log.push(line(res.map(|()| "constant")));
            }
        }
        Op::PinBit(k, bit) => {
            if let Some(i) = pick(k, insts) {
                let res = txn.add_pin_bit(InstId::new(i), &name(k), bit.map(i32::from));
                log.push(line(res));
            }
        }
        Op::SetTop(top) => {
            let top = top.and_then(|t| pick(t, modules)).map(ModuleId::new);
            log.push(line(txn.set_top(top).map(|()| "top")));
        }
        Op::SetDie(die) => log.push(line(txn.set_die(die.map(rect)).map(|()| "die"))),
        Op::Row(k, x, y, count) => {
            let step = Point { x: y, y: x };
            let at = Point { x, y };
            let id = txn.add_row(&name(k), &name(k + 1), at, Orient::FS, count, step);
            log.push(id.to_string());
        }
        Op::DeleteRow(k) => {
            if let Some(r) = pick(k, txn.design().rows.len()) {
                log.push(line(txn.delete_row(RowId::new(r)).map(|()| "delete_row")));
            }
        }
        Op::Track(layer, x, start, count, step) => {
            let dir = if x { TrackDir::X } else { TrackDir::Y };
            let res = txn.add_track(LayerId::new(layer % 4), dir, start, count, step);
            log.push(line(res));
        }
        Op::DeleteTrack(k) => {
            if let Some(t) = pick(k, txn.design().tracks.len()) {
                log.push(line(
                    txn.delete_track(TrackId::new(t)).map(|()| "delete_track"),
                ));
            }
        }
        Op::IoPin(k) => {
            if let Some(p) = pick(k, txn.design().ports.len()) {
                log.push(line(txn.add_io_pin(PortId::new(p))));
            }
        }
        Op::IoPinShape(k, layer, shape) => {
            if let Some(p) = pick(k, txn.design().io_pins.len()) {
                let layer = layer.map(|l| LayerId::new(l % 4));
                let res = txn.set_io_pin_shape(IoPinId::new(p), layer, rect(shape));
                log.push(line(res.map(|()| "io_shape")));
            }
        }
        Op::PlaceIoPin(k, x, y) => {
            if let Some(p) = pick(k, txn.design().io_pins.len()) {
                let at = Point { x, y };
                let res = txn.place_io_pin(IoPinId::new(p), at, Orient::W, PlaceStatus::Fixed);
                log.push(line(res.map(|()| "io_place")));
            }
        }
        Op::DeleteIoPin(k) => {
            if let Some(p) = pick(k, txn.design().io_pins.len()) {
                let res = txn.delete_io_pin(IoPinId::new(p));
                log.push(line(res.map(|()| "delete_io_pin")));
            }
        }
        Op::Blockage(kind, shape, density, layer) => {
            let kind = [
                BlockageKind::Placement,
                BlockageKind::PlacementSoft,
                BlockageKind::PlacementPartial,
                BlockageKind::Routing,
            ][usize::from(kind % 4)];
            // Includes negative zero, which the call stores as zero.
            let max_density = [0.0, -0.0, 12.5, 100.0, 101.0, f64::NAN][usize::from(density % 6)];
            let layer = layer.map(|l| LayerId::new(l % 4));
            log.push(line(txn.add_blockage(
                kind,
                rect(shape),
                max_density,
                layer,
            )));
        }
        Op::DeleteBlockage(k) => {
            if let Some(b) = pick(k, txn.design().blockages.len()) {
                let res = txn.delete_blockage(BlockageId::new(b));
                log.push(line(res.map(|()| "delete_blockage")));
            }
        }
        Op::Region(k, kind) => {
            let kind = [
                RegionKind::Fence,
                RegionKind::Guide,
                RegionKind::Plain,
                RegionKind::Inclusive,
            ][usize::from(kind % 4)];
            log.push(txn.add_region(&name(k), kind).to_string());
        }
        Op::RegionRect(k, shape) => {
            if let Some(r) = pick(k, txn.design().regions.len()) {
                let res = txn.add_region_rect(RegionId::new(r), rect(shape));
                log.push(line(res.map(|()| "region_rect")));
            }
        }
        Op::DeleteRegion(k) => {
            if let Some(r) = pick(k, txn.design().regions.len()) {
                let res = txn.delete_region(RegionId::new(r));
                log.push(line(res.map(|()| "delete_region")));
            }
        }
        Op::Group(k, region) => {
            let region = region
                .and_then(|r| pick(r, txn.design().regions.len()))
                .map(RegionId::new);
            log.push(line(txn.add_group(&name(k), region)));
        }
        Op::SetInstGroup(k, group) => {
            if let Some(i) = pick(k, insts) {
                let group = group
                    .and_then(|g| pick(g, txn.design().groups.len()))
                    .map(GroupId::new);
                let res = txn.set_inst_group(InstId::new(i), group);
                log.push(line(res.map(|()| "set_group")));
            }
        }
        Op::DeleteGroup(k) => {
            if let Some(g) = pick(k, txn.design().groups.len()) {
                log.push(line(
                    txn.delete_group(GroupId::new(g)).map(|()| "delete_group"),
                ));
            }
        }
        Op::Seg(k, layer, ax, ay, bx, by, width) => {
            if let Some(n) = pick(k, nets) {
                let res = txn.add_seg(crate::Seg::wire(
                    NetId::new(n),
                    LayerId::new(layer % 4),
                    Point { x: ax, y: ay },
                    Point { x: bx, y: by },
                    width,
                ));
                log.push(line(res));
            }
        }
        Op::DeleteSeg(k) => {
            if let Some(s) = pick(k, txn.design().segs.len()) {
                log.push(line(txn.delete_seg(SegId::new(s)).map(|()| "delete_seg")));
            }
        }
        Op::RouteSeg(k, layer, form, special, status, shape, r, ext) => {
            use crate::route_tables::{RouteKind, codes};
            if let (Some(n), Some(form), Some(status), Some(shape)) = (
                pick(k, nets),
                codes::form_from(form),
                codes::status_from(status),
                codes::shape_from(shape),
            ) {
                let r = rect(r);
                // Every mask, and one that a virtual connection may not have.
                let status_mask = u8::try_from(layer % 3).unwrap_or(0);
                let res = txn.add_seg(crate::Seg {
                    net: NetId::new(n),
                    layer: LayerId::new(layer % 4),
                    a: r.lo,
                    b: if form == crate::SegForm::Path {
                        Point {
                            x: r.lo.x,
                            y: r.hi.y,
                        }
                    } else {
                        r.hi
                    },
                    width: if form == crate::SegForm::Path { 2 } else { 0 },
                    ext_a: ext,
                    ext_b: None,
                    kind: if special {
                        RouteKind::Special
                    } else {
                        RouteKind::Regular
                    },
                    status,
                    shape,
                    form,
                    mask: std::num::NonZeroU8::new(status_mask),
                });
                log.push(line(res));
            }
        }
        Op::ViaDef(k, fixed, size) => {
            let l = |i| LayerId::new(i);
            let name = format!("via{}", k % 5);
            let res = if fixed {
                let r = Rect {
                    lo: Point { x: -size, y: -size },
                    hi: Point { x: size, y: size },
                };
                txn.add_via_def(
                    &name,
                    l(0),
                    l(1),
                    l(2),
                    vec![crate::library::Shape {
                        layer: l(1),
                        rect: r,
                        mask: u32::try_from(size).ok().filter(|m| *m > 0),
                    }],
                    None,
                )
            } else {
                let p = crate::library::ViaParams {
                    rule: "r".into(),
                    cut_size: Point { x: 2, y: 2 },
                    cut_spacing: Point { x: 1, y: 1 },
                    enc_bottom: Point::default(),
                    enc_top: Point::default(),
                    rows: u32::try_from(size).unwrap_or(0),
                    cols: 1,
                    origin: Point::default(),
                    offset_bottom: Point::default(),
                    offset_top: Point::default(),
                    pattern: None,
                };
                txn.add_via_def(&name, l(0), l(1), l(2), Vec::new(), Some(&p))
            };
            log.push(line(res));
        }
        Op::DeleteViaDef(k) => {
            if let Some(d) = pick(k, txn.design().via_defs.len()) {
                let res = txn.delete_via_def(craft_core::id::ViaDefId::new(d));
                log.push(line(res.map(|()| "delete_via_def")));
            }
        }
        Op::Via(k, def, lib, x, y, orient) => {
            use crate::route_tables::{RouteKind, RouteShape, RouteStatus, ViaRef};
            let defs = txn.design().via_defs.len();
            let via = match def {
                Some(d) => pick(d, defs).map(|d| ViaRef::Design(craft_core::id::ViaDefId::new(d))),
                None => Some(ViaRef::Lib(lib % 3)),
            };
            let o = crate::checkpoint::sections::orient_from_code(orient);
            if let (Some(n), Some(via), Some(orient)) = (pick(k, nets), via, o) {
                let res = txn.add_via(crate::Via {
                    net: NetId::new(n),
                    via,
                    at: Point { x, y },
                    orient,
                    kind: RouteKind::Special,
                    status: RouteStatus::Cover,
                    shape: RouteShape::Ring,
                    mask: craft_core::mask::ViaMask::from_bits(lib % 0x1000).unwrap_or_default(),
                });
                log.push(line(res));
            }
        }
        Op::DeleteVia(k) => {
            if let Some(v) = pick(k, txn.design().vias.len()) {
                let res = txn.delete_via(craft_core::id::ViaId::new(v));
                log.push(line(res.map(|()| "delete_via")));
            }
        }
        Op::DeleteNets(ref ks) => {
            let nets: Vec<NetId> = ks
                .iter()
                .filter_map(|&k| pick(k, txn.design().nets.len()))
                .map(NetId::new)
                .collect();
            if !nets.is_empty() {
                log.push(line(txn.delete_nets(&nets).map(|()| "delete_nets")));
            }
        }
        Op::Gcell(x, start, count, step) => {
            let axis = if x { TrackDir::X } else { TrackDir::Y };
            log.push(line(txn.add_gcell_grid(axis, start, count, step)));
        }
        Op::DeleteGcell(k) => {
            if let Some(g) = pick(k, txn.design().gcell_grid.len()) {
                let res = txn.delete_gcell_grid(craft_core::id::GcellGridId::new(g));
                log.push(line(res.map(|()| "delete_gcell_grid")));
            }
        }
        Op::SetInstOrigin(k, repair) => {
            if let Some(i) = pick(k, insts) {
                let o = if repair {
                    crate::InstOrigin::Repair
                } else {
                    crate::InstOrigin::Netlist
                };
                let res = txn.set_inst_origin(InstId::new(i), o);
                log.push(line(res.map(|()| "set_origin")));
            }
        }
        Op::SetInstKeep(k, keep) => {
            if let Some(i) = pick(k, insts) {
                let res = txn.set_inst_keep(InstId::new(i), keep);
                log.push(line(res.map(|()| "set_keep")));
            }
        }
        Op::SetLibs(k) => match LibSet::load("tt", &[lib_path(k)]) {
            Ok(libs) => log.push(line(txn.set_libs(libs).map(|()| "set_libs"))),
            Err(e) => log.push(format!("err {e}")),
        },
        _ => {}
    }
}

thread_local! {
    /// The directory of the library files of this thread. It is removed when the thread ends.
    static LIB_DIR: tempfile::TempDir = {
        use crate::libset::testlib::{tiny, write_lib};
        let dir = tempfile::tempdir().unwrap();
        for (file, layers) in [
            ("a.sclib", &["met1"][..]),
            ("b.sclib", &["met1", "met2"][..]),
            ("c.sclib", &["met1", "met2", "met3"][..]),
        ] {
            write_lib(dir.path(), file, &tiny("t", &["AND", "OR"], layers));
        }
        dir
    };
}

/// The path of one of three small library files, written on first use in this thread.
fn lib_path(k: u32) -> String {
    let file = ["a.sclib", "b.sclib", "c.sclib"][(k % 3) as usize];
    LIB_DIR.with(|d| d.path().join(file).to_string_lossy().into_owned())
}

/// Writes `db` to a checkpoint, loads it and returns the copy.
///
/// # Panics
/// When the copy differs from the original in content, names, marks or bytes.
fn reload(db: &Db) -> Db {
    let dir = tempfile::tempdir().unwrap();
    let hash = CheckpointHash::root(b"test-ops");
    let (a, b) = (dir.path().join("a.sccp"), dir.path().join("b.sccp"));
    let written = write(db, hash, "t", FactSet::new(), &a).unwrap();
    let (loaded, got) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
    assert_eq!(got, hash);
    assert!(
        db.snapshot().design.content_eq(&loaded.snapshot().design),
        "the loaded design differs"
    );
    assert_eq!(loaded.high_water(), db.high_water());
    assert!(loaded.names_column().iter().eq(db.names_column().iter()));
    write(&loaded, hash, "t", FactSet::new(), &b).unwrap();
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    loaded
}

/// Applies `ops` to `db` and returns one log line per call.
///
/// Targets come from the design the call sees, so no memory of earlier ops is needed.
/// Pending ops run in one `Txn` at `Commit` or `Drop`. Ops still pending at the end are
/// dropped.
pub(crate) fn run(db: &mut Db, ops: &[Op]) -> Vec<String> {
    let mut log = Vec::new();
    let mut pending: Vec<Op> = Vec::new();
    for op in ops {
        match op {
            Op::Commit | Op::Drop | Op::Reload => {
                let mut txn = db.begin();
                for pend in pending.drain(..) {
                    apply(&mut txn, &pend, &mut log);
                }
                if matches!(op, Op::Commit | Op::Reload) {
                    let change = txn.commit("g");
                    log.push(format!("commit {:?}", db.step_epoch(change.epoch)));
                } else {
                    drop(txn);
                    log.push("drop".to_owned());
                }
                if matches!(op, Op::Reload) {
                    *db = reload(db);
                    log.push("reload".to_owned());
                }
            }
            Op::Undo | Op::Redo => {
                let r = if matches!(op, Op::Undo) {
                    db.undo()
                } else {
                    db.redo()
                };
                log.push(match r {
                    Ok(c) => format!("{op:?} {:?}", db.step_epoch(c.epoch)),
                    Err(e) => format!("err {e}"),
                });
            }
            Op::Compact => log.push(match db.compact() {
                Ok(remap) => format!("compact {remap:?} {:?}", db.step_epoch(db.snapshot().epoch)),
                Err(e) => format!("err {e}"),
            }),
            other => pending.push(other.clone()),
        }
    }
    log
}

#[cfg(test)]
mod tests {
    use super::reload;
    /// Every table holds a row, the design reloads equal, and the second write is
    /// byte-identical (checked by `reload`).
    #[test]
    fn every_table_survives_reload() {
        let db = crate::fuzz::rich_db();
        let d = db.snapshot().design;
        assert!(d.top.is_some() && d.die.is_some());
        for (what, n) in [
            ("modules", d.modules.len()),
            ("insts", d.insts.len()),
            ("nets", d.nets.len()),
            ("pins", d.pins.len()),
            ("ports", d.ports.len()),
            ("buses", d.buses.len()),
            ("rows", d.rows.len()),
            ("tracks", d.tracks.len()),
            ("io_pins", d.io_pins.len()),
            ("blockages", d.blockages.len()),
            ("regions", d.regions.len()),
            ("region_rects", d.region_rects.len()),
            ("groups", d.groups.len()),
            ("segs", d.segs.len()),
            ("dp_regions", d.dp_regions.len()),
            ("vias", d.vias.len()),
            ("via_defs", d.via_defs.len()),
            ("gcell_grid", d.gcell_grid.len()),
        ] {
            assert!(n > 0, "{what} is empty");
        }
        let loaded = reload(&db);
        assert!(!loaded.snapshot().design.segs.is_empty());
    }
}
