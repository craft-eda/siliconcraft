//! Connectivity on the canvas, as state without a window: what the selection asks the server,
//! what came back, and what the canvas draws from it (the wires of a net, its pins, fly-lines).
//!
//! Every reply names its content id and is kept only while that id is the one on screen; every
//! request is built here and sent by the caller through the session threads.

use crate::client::{ConnRow, PointRow, ShapeRow};

/// A net with at most this many placed loads draws a fly-line to each of them; a bigger one only
/// to the nearest ones.
pub const FLY_LIMIT: usize = 16;
/// The most rectangles one shapes request asks for.
pub const SHAPE_LIMIT: u32 = 20_000;
/// The most other ends per net of an instance.
pub const NEAREST: u32 = 32;
/// The most pins of an instance in one connections request.
pub const CONN_PINS: u32 = 256;
/// The most pages of the points route that one selection reads (1000 pins each).
pub const POINT_PAGES: usize = 10;
/// The share of the view that a shapes window adds on each side.
const MARGIN: f64 = 0.25;
/// A window that holds this many times the area of the view is refetched when the reply was cut.
const ZOOM_REFETCH: f64 = 6.0;
/// How long a failed request waits before it is asked again, in seconds (the tile rule).
use crate::tiles::RETRY_AFTER;

/// What the fly-line toggle shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlyMode {
    /// No fly-lines (the wires of a selected net are still drawn).
    Off,
    /// The fly-lines of the selection.
    #[default]
    Selection,
}

impl FlyMode {
    /// The next state of the toggle.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            FlyMode::Off => FlyMode::Selection,
            FlyMode::Selection => FlyMode::Off,
        }
    }

    /// The name on the toolbar.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            FlyMode::Off => "off",
            FlyMode::Selection => "selection",
        }
    }
}

/// The direction of a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Driver,
    Load,
    Bidir,
}

impl Dir {
    fn parse(s: &str) -> Dir {
        match s {
            "driver" => Dir::Driver,
            "load" => Dir::Load,
            _ => Dir::Bidir,
        }
    }
}

/// A pin or port with its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    /// `owner/pin`.
    pub label: String,
    /// The name of the owner (an instance, or a module for a port).
    pub owner_name: String,
    /// The name of the pin.
    pub name: String,
    /// The row of the owner.
    pub owner: u32,
    /// The place in DBU, when it has one.
    pub point: Option<[i32; 2]>,
    pub dir: Dir,
}

impl Pin {
    /// The pin of a reply row.
    #[must_use]
    pub fn from_row(r: &PointRow) -> Pin {
        Pin {
            label: sc_core::hier_name::object(&r.owner.name, &r.pin.name),
            owner_name: r.owner.name.clone(),
            name: r.pin.name.clone(),
            owner: r.owner.id,
            point: r.x.zip(r.y).map(|(x, y)| [x, y]),
            dir: Dir::parse(&r.dir),
        }
    }
}

/// A rectangle of the wiring of a net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    pub layer: u16,
    pub layer_name: String,
    /// True for a wire (a via part is not).
    pub wire: bool,
    pub rect: [i32; 4],
}

impl Shape {
    fn from_row(r: &ShapeRow) -> Shape {
        Shape {
            layer: r.layer,
            layer_name: r.layer_name.clone(),
            wire: r.kind == "wire" || r.kind == "special_wires",
            rect: r.rect,
        }
    }
}

/// The rectangles of a net that are on screen, and the window they were asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shapes {
    pub items: Vec<Shape>,
    /// The window of the request; `None` is the whole net.
    pub window: Option<[i32; 4]>,
    /// True when the server had more rectangles in the window.
    pub cut: bool,
}

/// The routed length of one layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerLength {
    pub layer: u16,
    pub name: String,
    /// The sum of the long sides of its wires in DBU.
    pub length: i64,
}

/// Length and vias of a net, from its first reply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub layers: Vec<LayerLength>,
    pub vias: usize,
    /// True when the reply was cut: the numbers are lower bounds.
    pub cut: bool,
}

/// The pins of a net.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pins {
    pub pins: Vec<Pin>,
    /// True when the net has more pins than were read.
    pub cut: bool,
}

/// What one selected net shows.
#[derive(Clone, Debug, PartialEq)]
pub struct NetData {
    pub cid: String,
    pub id: u32,
    pub pins: Option<Pins>,
    pub shapes: Option<Shapes>,
    pub stats: Option<Stats>,
    /// When the last shapes request failed; cleared by a reply.
    shapes_failed: Option<f64>,
    /// When the last points request failed; cleared by a reply.
    pins_failed: Option<f64>,
    /// The window of the shapes request on its way.
    #[allow(
        clippy::option_option,
        reason = "none: nothing asked; some(none): the whole net was asked"
    )]
    inflight: Option<Option<[i32; 4]>>,
}

/// One pin of a selected instance and its net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conn {
    pub pin: Pin,
    pub net: Option<(u32, String)>,
    pub others: Vec<Pin>,
    pub total: u64,
    pub cut: bool,
    /// The box of every placed end of the net, `[x0, y0, x1, y1]`.
    pub bbox: Option<[i32; 4]>,
}

impl Conn {
    #[must_use]
    pub fn from_row(r: &ConnRow) -> Conn {
        Conn {
            pin: Pin::from_row(&r.pin),
            net: r.net.as_ref().map(|n| (n.id, n.name.clone())),
            others: r.others.iter().map(Pin::from_row).collect(),
            total: r.others_total,
            cut: r.cut,
            bbox: r.bbox,
        }
    }
}

/// What a selected instance shows.
#[derive(Clone, Debug, PartialEq)]
pub struct InstData {
    pub cid: String,
    pub id: u32,
    pub conns: Option<Vec<Conn>>,
    /// True when the instance has more pins than were read.
    pub pins_cut: bool,
    /// When the last request failed; cleared by a reply.
    failed: Option<f64>,
}

/// A request the state wants sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    Points {
        cid: String,
        net: u32,
    },
    Shapes {
        cid: String,
        net: u32,
        window: Option<[i32; 4]>,
    },
    Connections {
        cid: String,
        inst: u32,
    },
}

/// The connectivity state of the canvas.
#[derive(Clone, Debug)]
pub struct NetView {
    pub mode: FlyMode,
    /// Clock, reset and power nets of an instance are drawn.
    pub show_infra: bool,
    /// The wiring of the selected net is drawn on every layer (the switch of the net card in
    /// Properties).
    pub show_net: bool,
    pub net: Option<NetData>,
    pub inst: Option<InstData>,
}

impl Default for NetView {
    fn default() -> Self {
        Self {
            mode: FlyMode::default(),
            show_infra: false,
            show_net: true,
            net: None,
            inst: None,
        }
    }
}

impl NetView {
    /// The selection changed (or the content id did): drops what was there and says what to ask.
    pub fn select(&mut self, cid: &str, kind: &str, id: u32) -> Vec<Want> {
        self.net = None;
        self.inst = None;
        match kind {
            "net" => {
                self.net = Some(NetData {
                    cid: cid.to_owned(),
                    id,
                    pins: None,
                    shapes: None,
                    stats: None,
                    shapes_failed: None,
                    pins_failed: None,
                    inflight: Some(None),
                });
                vec![
                    Want::Points {
                        cid: cid.to_owned(),
                        net: id,
                    },
                    Want::Shapes {
                        cid: cid.to_owned(),
                        net: id,
                        window: None,
                    },
                ]
            }
            "instance" => {
                self.inst = Some(InstData {
                    cid: cid.to_owned(),
                    id,
                    conns: None,
                    pins_cut: false,
                    failed: None,
                });
                self.connection_wants()
            }
            _ => Vec::new(),
        }
    }

    /// Nothing is selected.
    pub fn clear(&mut self) {
        self.net = None;
        self.inst = None;
    }

    fn connection_wants(&self) -> Vec<Want> {
        match &self.inst {
            Some(i) if self.mode != FlyMode::Off && i.conns.is_none() => vec![Want::Connections {
                cid: i.cid.clone(),
                inst: i.id,
            }],
            _ => Vec::new(),
        }
    }

    /// The toggle moved.
    pub fn set_mode(&mut self, mode: FlyMode) -> Vec<Want> {
        self.mode = mode;
        self.connection_wants()
    }

    /// The points of a net arrived. Returns false when the reply is not for the selection (an old
    /// content id, another net).
    pub fn apply_points(&mut self, active: &str, cid: &str, net: u32, pins: Pins) -> bool {
        match &mut self.net {
            Some(n) if n.cid == cid && cid == active && n.id == net => {
                n.pins = Some(pins);
                n.pins_failed = None;
                true
            }
            _ => false,
        }
    }

    /// The shapes of a net arrived (see [`NetView::apply_points`]).
    pub fn apply_shapes(
        &mut self,
        active: &str,
        cid: &str,
        net: u32,
        window: Option<[i32; 4]>,
        items: &[ShapeRow],
        cut: bool,
    ) -> bool {
        let Some(n) = &mut self.net else {
            return false;
        };
        if n.cid != cid || cid != active || n.id != net || n.inflight != Some(window) {
            return false;
        }
        n.inflight = None;
        n.shapes_failed = None;
        let items: Vec<Shape> = items.iter().map(Shape::from_row).collect();
        if n.stats.is_none() {
            n.stats = Some(stats_of(&items, cut));
        }
        n.shapes = Some(Shapes { items, window, cut });
        true
    }

    /// A shapes request failed at `now` (seconds): nothing asks again before [`RETRY_AFTER`].
    pub fn shapes_failed(&mut self, cid: &str, net: u32, window: Option<[i32; 4]>, now: f64) {
        if let Some(n) = &mut self.net
            && n.cid == cid
            && n.id == net
            && n.inflight == Some(window)
        {
            n.inflight = None;
            n.shapes_failed = Some(now);
        }
    }

    /// A points request failed at `now`.
    pub fn points_failed(&mut self, cid: &str, net: u32, now: f64) {
        if let Some(n) = &mut self.net
            && n.cid == cid
            && n.id == net
        {
            n.pins_failed = Some(now);
        }
    }

    /// A connections request failed at `now`.
    pub fn connections_failed(&mut self, cid: &str, inst: u32, now: f64) {
        if let Some(i) = &mut self.inst
            && i.cid == cid
            && i.id == inst
        {
            i.failed = Some(now);
        }
    }

    /// The requests to ask again at `now`: the points of a net and the connections of an
    /// instance that failed at least [`RETRY_AFTER`] ago. Each is asked once per period.
    pub fn retry(&mut self, now: f64) -> Vec<Want> {
        let mut wants = Vec::new();
        if let Some(n) = &mut self.net
            && n.pins_failed.is_some_and(|t| now - t >= RETRY_AFTER)
        {
            n.pins_failed = None;
            wants.push(Want::Points {
                cid: n.cid.clone(),
                net: n.id,
            });
        }
        if self.mode != FlyMode::Off
            && let Some(i) = &mut self.inst
            && i.failed.is_some_and(|t| now - t >= RETRY_AFTER)
        {
            i.failed = None;
            wants.push(Want::Connections {
                cid: i.cid.clone(),
                inst: i.id,
            });
        }
        wants
    }

    /// The text of the failure of a request that waits to be asked again, if there is one.
    #[must_use]
    pub fn failure_text(&self) -> Option<&'static str> {
        let net = self
            .net
            .as_ref()
            .is_some_and(|n| n.shapes_failed.is_some() || n.pins_failed.is_some());
        let inst = self.inst.as_ref().is_some_and(|i| i.failed.is_some());
        (net || inst).then_some("Request failed, asking again")
    }

    /// The connections of an instance arrived (see [`NetView::apply_points`]).
    pub fn apply_connections(
        &mut self,
        active: &str,
        cid: &str,
        inst: u32,
        conns: Vec<Conn>,
        pins_cut: bool,
    ) -> bool {
        match &mut self.inst {
            Some(i) if i.cid == cid && cid == active && i.id == inst => {
                i.conns = Some(conns);
                i.pins_cut = pins_cut;
                i.failed = None;
                true
            }
            _ => false,
        }
    }

    /// The shapes request a frame with `view` (`[x0, y0, x1, y1]` DBU) needs at `now`, if any.
    /// It marks the request as on its way, so one asks at a time, and after a failure it waits
    /// [`RETRY_AFTER`] seconds.
    pub fn want_window(&mut self, view: [i32; 4], now: f64) -> Option<Want> {
        let n = self.net.as_mut()?;
        if n.inflight.is_some() || n.shapes_failed.is_some_and(|t| now - t < RETRY_AFTER) {
            return None;
        }
        let window = match &n.shapes {
            // The whole net has not arrived: only a failure asks again.
            None if n.shapes_failed.is_some() => None,
            Some(s) if window_needed(s, view) => Some(expand(view, MARGIN)),
            None | Some(_) => return None,
        };
        n.inflight = Some(window);
        Some(Want::Shapes {
            cid: n.cid.clone(),
            net: n.id,
            window,
        })
    }

    /// True when a selected net has no wiring at all (the whole net was read and is empty).
    #[must_use]
    pub fn unrouted(&self) -> bool {
        self.net.as_ref().is_some_and(|n| {
            n.shapes
                .as_ref()
                .is_some_and(|s| s.items.is_empty() && !s.cut && s.window.is_none())
        })
    }

    /// The star of an unrouted selected net, when the Fly-lines row (`fly`) shows it.
    #[must_use]
    pub fn star(&self, fly: bool) -> Option<Star> {
        if self.mode == FlyMode::Off || !fly || !self.unrouted() {
            return None;
        }
        let pins = &self.net.as_ref()?.pins.as_ref()?.pins;
        star(pins, FLY_LIMIT)
    }

    /// The connections of a selected instance, once they arrived.
    #[must_use]
    pub fn conns(&self) -> Option<&[Conn]> {
        self.inst.as_ref()?.conns.as_deref()
    }

    /// The text of the badge that says something was cut, if something was.
    #[must_use]
    pub fn cut_text(&self) -> Option<&'static str> {
        if self.inst.as_ref().is_some_and(|i| i.pins_cut) {
            return Some("Pins cut");
        }
        let n = self.net.as_ref()?;
        let wires = n.shapes.as_ref().is_some_and(|s| s.cut);
        let pins = n.pins.as_ref().is_some_and(|p| p.cut);
        match (wires, pins) {
            (true, true) => Some("Wires and pins cut, zoom in"),
            (true, false) => Some("Wires cut, zoom in"),
            (false, true) => Some("Pins cut"),
            (false, false) => None,
        }
    }

    /// The lines of a selected instance and the legend of its nets, when the toggle shows them.
    #[must_use]
    pub fn instance_plan(&self, fly: bool) -> Option<InstancePlan> {
        if self.mode == FlyMode::Off || !fly {
            return None;
        }
        let conns = self.inst.as_ref()?.conns.as_ref()?;
        Some(instance_plan(conns, self.show_infra))
    }
}

/// True when the shapes on screen do not serve `view`.
#[must_use]
pub fn window_needed(s: &Shapes, view: [i32; 4]) -> bool {
    if !s.cut && s.window.is_none() {
        return false;
    }
    match s.window {
        None => s.cut,
        Some(w) => {
            let inside = w[0] <= view[0] && w[1] <= view[1] && w[2] >= view[2] && w[3] >= view[3];
            !inside || (s.cut && area(w) >= ZOOM_REFETCH * area(view))
        }
    }
}

fn area(r: [i32; 4]) -> f64 {
    (f64::from(r[2]) - f64::from(r[0])).max(1.0) * (f64::from(r[3]) - f64::from(r[1])).max(1.0)
}

/// `r` grown by `share` of its size on every side.
#[must_use]
pub fn expand(r: [i32; 4], share: f64) -> [i32; 4] {
    let dx = (f64::from(r[2]) - f64::from(r[0])) * share;
    let dy = (f64::from(r[3]) - f64::from(r[1])) * share;
    #[allow(clippy::cast_possible_truncation, reason = "clamped to the i32 range")]
    let g = |v: f64| v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    [
        g(f64::from(r[0]) - dx),
        g(f64::from(r[1]) - dy),
        g(f64::from(r[2]) + dx),
        g(f64::from(r[3]) + dy),
    ]
}

fn stats_of(items: &[Shape], cut: bool) -> Stats {
    let mut layers: Vec<LayerLength> = Vec::new();
    let mut vias = 0;
    for s in items {
        if !s.wire {
            vias += 1;
            continue;
        }
        let len = i64::from((s.rect[2] - s.rect[0]).max(s.rect[3] - s.rect[1]));
        match layers.iter_mut().find(|l| l.layer == s.layer) {
            Some(l) => l.length += len,
            None => layers.push(LayerLength {
                layer: s.layer,
                name: s.layer_name.clone(),
                length: len,
            }),
        }
    }
    layers.sort_by_key(|l| l.layer);
    Stats { layers, vias, cut }
}

/// The driver and the fanout of a net from its pins: `(label, loads)`.
#[must_use]
pub fn driver_and_fanout(pins: &[Pin]) -> (Option<&str>, usize) {
    let driver = pins.iter().find(|p| p.dir == Dir::Driver);
    let fanout = pins.iter().filter(|p| p.dir != Dir::Driver).count();
    (driver.map(|p| p.label.as_str()), fanout)
}

fn manhattan(a: [i32; 2], b: [i32; 2]) -> i64 {
    (i64::from(a[0]) - i64::from(b[0])).abs() + (i64::from(a[1]) - i64::from(b[1])).abs()
}

/// Star fly-lines of an unrouted net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Star {
    pub from: [i32; 2],
    /// The loads that get a line, nearest first.
    pub to: Vec<[i32; 2]>,
    /// The placed loads without a line.
    pub more: usize,
    /// The box of every placed end, when some loads have no line.
    pub bbox: Option<[i32; 4]>,
}

/// The star from the first driver with a place to its placed loads: at most `limit` lines, the
/// nearest ones. `None` without a placed driver or a placed load.
#[must_use]
pub fn star(pins: &[Pin], limit: usize) -> Option<Star> {
    let from = pins
        .iter()
        .find(|p| p.dir == Dir::Driver && p.point.is_some())?
        .point?;
    let mut loads: Vec<[i32; 2]> = pins
        .iter()
        .filter(|p| p.dir != Dir::Driver)
        .filter_map(|p| p.point)
        .collect();
    if loads.is_empty() {
        return None;
    }
    loads.sort_by_key(|p| manhattan(from, *p));
    let more = loads.len().saturating_sub(limit);
    let bbox = (more > 0).then(|| {
        let mut b = [from[0], from[1], from[0], from[1]];
        for p in pins.iter().filter_map(|p| p.point) {
            b = [
                b[0].min(p[0]),
                b[1].min(p[1]),
                b[2].max(p[0]),
                b[3].max(p[1]),
            ];
        }
        b
    });
    loads.truncate(limit);
    Some(Star {
        from,
        to: loads,
        more,
        bbox,
    })
}

/// What kind of net it is, when it is not a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetClass {
    Clock,
    Reset,
    Power,
}

impl NetClass {
    /// The name in a legend.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            NetClass::Clock => "clock",
            NetClass::Reset => "reset",
            NetClass::Power => "power",
        }
    }
}

/// The class of a net from its name: the leaf of its path, split at `_`, `.`, `[`, `]`, `$`,
/// `:` and digits, matched on the words `clk`, `clock`, `rst`, `reset`, `vdd`, `vss`, `gnd`,
/// `vcc` and `power`.
#[must_use]
pub fn net_class(name: &str) -> Option<NetClass> {
    let leaf = name
        .rsplit(|c| sc_core::hier_name::is_sep(c) || c == '\\')
        .next()
        .unwrap_or(name);
    let mut class = None;
    for word in leaf
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
    {
        let w = word.to_ascii_lowercase();
        let c = match w.as_str() {
            "clk" | "clock" | "clki" | "clko" | "ck" => NetClass::Clock,
            "rst" | "reset" | "rstn" | "resetn" | "nrst" | "nreset" | "rsti" => NetClass::Reset,
            "vdd" | "vss" | "gnd" | "vcc" | "vpwr" | "vgnd" | "power" | "vddio" | "vssio" => {
                NetClass::Power
            }
            _ => continue,
        };
        class = Some(c);
        break;
    }
    class
}

/// The palette slot of net `id`: the same for a net in every selection and every frame. The
/// drawing takes it modulo the palette length.
#[must_use]
pub fn net_slot(id: u32) -> usize {
    ((id.wrapping_mul(2_654_435_761)) >> 16) as usize
}

/// One line of an instance's fly-lines, from the driver side to the load side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub from: [i32; 2],
    pub to: [i32; 2],
    pub net: u32,
}

/// One net in the legend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegendRow {
    pub net: u32,
    pub name: String,
    pub class: Option<NetClass>,
    /// The pins of the instance on it.
    pub pins: usize,
    /// True when the net is behind the switch and not drawn.
    pub hidden: bool,
}

/// An end of a fly-line: a pin of another instance on a net of the selected one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub net: u32,
    pub at: [i32; 2],
    pub dir: Dir,
    /// The name of its owner, the text of its label.
    pub owner: String,
}

/// One row of the connections table of an instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnView {
    /// The pin of the instance.
    pub pin: String,
    pub dir: Dir,
    pub net: u32,
    pub net_name: String,
    /// The other ends of the net.
    pub fanout: u64,
    pub class: Option<NetClass>,
    /// True when the net is behind the switch and not drawn.
    pub hidden: bool,
    /// The box of the net, to zoom to.
    pub bbox: Option<[i32; 4]>,
}

/// The rows of the connections table: every connected pin of the instance, in pin order.
#[must_use]
pub fn connection_rows(conns: &[Conn], show_infra: bool) -> Vec<ConnView> {
    conns
        .iter()
        .filter_map(|c| {
            let (net, name) = c.net.as_ref()?;
            let class = net_class(name);
            Some(ConnView {
                pin: c.pin.name.clone(),
                dir: c.pin.dir,
                net: *net,
                net_name: name.clone(),
                fanout: c.total,
                class,
                hidden: class.is_some() && !show_infra,
                bbox: c.bbox,
            })
        })
        .collect()
}

/// The fly-lines of an instance and its legend.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstancePlan {
    pub lines: Vec<Line>,
    /// The ends the lines run to, outlined and labelled on the canvas, in line order.
    pub ends: Vec<End>,
    /// The pins of the instance itself that have a line: `(net, place, direction)`.
    pub own: Vec<(u32, [i32; 2], Dir)>,
    pub legend: Vec<LegendRow>,
    /// Nets with more other ends than the reply carries.
    pub cut_nets: usize,
}

/// Lines from every pin of an instance to the other pins of its net: an input from the driver of
/// its net, an output to the loads (a pin that goes both ways, to every other end). Clock, reset
/// and power nets only with `show_infra`.
#[must_use]
pub fn instance_plan(conns: &[Conn], show_infra: bool) -> InstancePlan {
    let mut plan = InstancePlan::default();
    let mut cut: Vec<u32> = Vec::new();
    for c in conns {
        let Some((net, name)) = &c.net else {
            continue;
        };
        let class = net_class(name);
        let hidden = class.is_some() && !show_infra;
        match plan.legend.iter_mut().find(|l| l.net == *net) {
            Some(l) => l.pins += 1,
            None => plan.legend.push(LegendRow {
                net: *net,
                name: name.clone(),
                class,
                pins: 1,
                hidden,
            }),
        }
        if hidden {
            continue;
        }
        if c.cut && !cut.contains(net) {
            cut.push(*net);
        }
        let Some(me) = c.pin.point else {
            continue;
        };
        plan.own.push((*net, me, c.pin.dir));
        match c.pin.dir {
            Dir::Load => {
                if let Some(d) = c
                    .others
                    .iter()
                    .find(|o| o.dir == Dir::Driver && o.point.is_some())
                    .and_then(|o| o.point)
                {
                    plan.lines.push(Line {
                        from: d,
                        to: me,
                        net: *net,
                    });
                    if let Some(o) = c.others.iter().find(|o| o.point == Some(d)) {
                        plan.ends.push(End {
                            net: *net,
                            at: d,
                            dir: o.dir,
                            owner: o.owner_name.clone(),
                        });
                    }
                }
            }
            Dir::Driver | Dir::Bidir => {
                for o in &c.others {
                    if o.dir == Dir::Driver && c.pin.dir == Dir::Driver {
                        continue;
                    }
                    if let Some(p) = o.point {
                        plan.lines.push(Line {
                            from: me,
                            to: p,
                            net: *net,
                        });
                        plan.ends.push(End {
                            net: *net,
                            at: p,
                            dir: o.dir,
                            owner: o.owner_name.clone(),
                        });
                    }
                }
            }
        }
    }
    plan.cut_nets = cut.len();
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{NetRef, Owner, PinRef};

    const CID: &str = "cid-a";

    fn row(owner: &str, pin: &str, p: Option<[i32; 2]>, dir: &str) -> PointRow {
        PointRow {
            pin: PinRef {
                kind: "pin".into(),
                id: 1,
                name: pin.into(),
            },
            owner: Owner {
                kind: "instance".into(),
                id: 7,
                name: owner.into(),
            },
            x: p.map(|p| p[0]),
            y: p.map(|p| p[1]),
            dir: dir.into(),
            rect: None,
        }
    }

    fn pin_named(name: &str) -> Pin {
        Pin {
            name: name.into(),
            ..pin(None, Dir::Load)
        }
    }

    fn pin(p: Option<[i32; 2]>, dir: Dir) -> Pin {
        Pin {
            label: "u/p".into(),
            owner_name: "u".into(),
            name: "p".into(),
            owner: 1,
            point: p,
            dir,
        }
    }

    fn shape(layer: u16, kind: &str, rect: [i32; 4]) -> ShapeRow {
        ShapeRow {
            layer,
            layer_name: format!("met{layer}"),
            kind: kind.into(),
            special: false,
            rect,
        }
    }

    #[test]
    fn selecting_a_net_asks_for_points_and_the_whole_net() {
        let mut v = NetView::default();
        let w = v.select(CID, "net", 9);
        assert_eq!(
            w,
            vec![
                Want::Points {
                    cid: CID.into(),
                    net: 9
                },
                Want::Shapes {
                    cid: CID.into(),
                    net: 9,
                    window: None
                },
            ]
        );
    }

    #[test]
    fn selecting_an_instance_asks_for_its_connections_unless_the_toggle_is_off() {
        let mut v = NetView::default();
        assert_eq!(
            v.select(CID, "instance", 3),
            vec![Want::Connections {
                cid: CID.into(),
                inst: 3
            }]
        );
        let mut off = NetView {
            mode: FlyMode::Off,
            ..NetView::default()
        };
        assert_eq!(off.select(CID, "instance", 3), Vec::<Want>::new());
        // Switching it on asks for what was skipped.
        assert_eq!(
            off.set_mode(FlyMode::Selection),
            vec![Want::Connections {
                cid: CID.into(),
                inst: 3
            }]
        );
        assert_eq!(v.select(CID, "pin", 3), Vec::<Want>::new());
        assert!(v.net.is_none() && v.inst.is_none());
    }

    #[test]
    fn a_cut_reply_shows_the_badge_and_a_complete_one_does_not() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        assert_eq!(v.cut_text(), None);
        let items = [shape(1, "wire", [0, 0, 100, 10])];
        assert!(v.apply_shapes(CID, CID, 1, None, &items, true));
        assert_eq!(v.cut_text(), Some("Wires cut, zoom in"));
        assert!(v.apply_points(
            CID,
            CID,
            1,
            Pins {
                pins: vec![],
                cut: true
            }
        ));
        assert_eq!(v.cut_text(), Some("Wires and pins cut, zoom in"));
        let mut w = NetView::default();
        let _ = w.select(CID, "net", 1);
        assert!(w.apply_shapes(CID, CID, 1, None, &items, false));
        assert_eq!(w.cut_text(), None);
    }

    #[test]
    fn replies_of_an_old_content_id_or_another_selection_are_dropped() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        let items = [shape(1, "wire", [0, 0, 100, 10])];
        // The server moved on: the active id is not the one asked.
        assert!(!v.apply_shapes("cid-b", CID, 1, None, &items, false));
        assert!(!v.apply_points("cid-b", CID, 1, Pins::default()));
        // A reply for another net.
        assert!(!v.apply_shapes(CID, CID, 2, None, &items, false));
        // A reply for a window that is not the one on its way.
        assert!(!v.apply_shapes(CID, CID, 1, Some([0, 0, 1, 1]), &items, false));
        assert!(v.net.as_ref().unwrap().shapes.is_none());
        // After a switch the selection is asked again in the new id; the old reply stays out.
        let w = v.select("cid-b", "net", 1);
        assert!(matches!(&w[0], Want::Points { cid, .. } if cid == "cid-b"));
        assert!(!v.apply_shapes("cid-b", CID, 1, None, &items, false));
        assert!(v.apply_shapes("cid-b", "cid-b", 1, None, &items, false));
        let mut i = NetView::default();
        let _ = i.select(CID, "instance", 3);
        assert!(!i.apply_connections("cid-b", CID, 3, vec![], false));
        assert!(!i.apply_connections(CID, CID, 4, vec![], false));
        assert!(i.apply_connections(CID, CID, 3, vec![], false));
    }

    #[test]
    fn refetch_follows_the_view_only_when_the_reply_was_cut() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        let view = [0, 0, 1000, 1000];
        // Nothing yet: the first request is on its way.
        assert!(v.want_window(view, 0.0).is_none());
        let items = [shape(1, "wire", [0, 0, 100, 10])];
        assert!(v.apply_shapes(CID, CID, 1, None, &items, false));
        assert!(
            v.want_window(view, 0.0).is_none(),
            "the whole net is in memory"
        );

        let mut c = NetView::default();
        let _ = c.select(CID, "net", 1);
        assert!(c.apply_shapes(CID, CID, 1, None, &items, true));
        let Some(Want::Shapes { window, .. }) = c.want_window(view, 0.0) else {
            panic!("a cut net asks for the view");
        };
        let window = window.unwrap();
        assert!(window[0] < 0 && window[2] > 1000, "the window has a margin");
        // One request at a time.
        assert!(c.want_window([5000, 5000, 6000, 6000], 0.0).is_none());
        assert!(c.apply_shapes(CID, CID, 1, Some(window), &items, true));
        // The same view again: no request.
        assert!(c.want_window(view, 0.0).is_none());
        // A small pan stays inside the margin.
        assert!(c.want_window([100, 100, 1100, 1100], 0.0).is_none());
        // A big pan leaves the window.
        assert!(c.want_window([4000, 0, 5000, 1000], 0.0).is_some());
    }

    #[test]
    fn zooming_in_refetches_a_cut_window_but_not_a_complete_one() {
        let w = [0, 0, 2250, 2250];
        let cut = Shapes {
            items: vec![],
            window: Some(w),
            cut: true,
        };
        assert!(window_needed(&cut, [900, 900, 1100, 1100]));
        let complete = Shapes { cut: false, ..cut };
        assert!(!window_needed(&complete, [900, 900, 1100, 1100]));
        assert!(window_needed(&complete, [2000, 2000, 3000, 3000]));
    }

    #[test]
    fn a_failed_request_waits_before_it_asks_again() {
        let view = [0, 0, 1000, 1000];
        // The first, whole-net request fails: it is asked again once per period, no sooner.
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        v.shapes_failed(CID, 1, None, 10.0);
        assert!(!v.unrouted(), "an unknown net is not drawn as unrouted");
        assert!(v.failure_text().is_some());
        let mut asked = 0;
        let mut t = 10.0;
        for _ in 0..600 {
            t += 0.01;
            if v.want_window(view, t).is_some() {
                asked += 1;
                v.shapes_failed(CID, 1, None, t);
            }
        }
        // Six seconds of frames: at most one request per two seconds.
        assert!((2..=3).contains(&asked), "{asked}");
        // Once more, then every other frame inside the wait is refused, whatever the view.
        let t = t + 2.5;
        let _ = v.want_window(view, t);
        v.shapes_failed(CID, 1, None, t);
        assert!(v.want_window(view, t + 0.5).is_none());
        assert!(v.want_window([5000, 5000, 6000, 6000], t + 0.5).is_none());
        assert!(v.want_window(view, t + RETRY_AFTER + 0.1).is_some());

        // A pan refetch that fails on a net that has shapes.
        let mut c = NetView::default();
        let _ = c.select(CID, "net", 1);
        let items = [shape(1, "wire", [0, 0, 100, 10])];
        assert!(c.apply_shapes(CID, CID, 1, None, &items, true));
        let Some(Want::Shapes { window, .. }) = c.want_window(view, 20.0) else {
            panic!("asks for the view");
        };
        c.shapes_failed(CID, 1, window, 20.1);
        assert!(c.want_window(view, 20.2).is_none());
        assert!(c.want_window(view, 21.9).is_none());
        let Some(Want::Shapes { window: w2, .. }) = c.want_window(view, 22.2) else {
            panic!("asks again after the wait");
        };
        assert_eq!(w2, window);
        // A reply ends the failure.
        assert!(c.apply_shapes(CID, CID, 1, w2, &items, true));
        assert_eq!(c.failure_text(), None);
    }

    #[test]
    fn failed_points_and_connections_are_retried_once_per_period() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        v.points_failed(CID, 1, 5.0);
        assert_eq!(v.retry(6.0), Vec::<Want>::new());
        assert_eq!(
            v.retry(7.1),
            vec![Want::Points {
                cid: CID.into(),
                net: 1
            }]
        );
        assert!(v.retry(7.2).is_empty(), "asked, now waiting for the reply");
        let mut i = NetView::default();
        let _ = i.select(CID, "instance", 4);
        i.connections_failed(CID, 4, 1.0);
        assert_eq!(i.retry(2.9), Vec::<Want>::new());
        assert_eq!(
            i.retry(3.0),
            vec![Want::Connections {
                cid: CID.into(),
                inst: 4
            }]
        );
        // A failure of another selection is ignored.
        i.connections_failed(CID, 9, 3.0);
        assert_eq!(i.retry(9.0), Vec::<Want>::new());
    }

    #[test]
    fn the_connections_table_lists_every_connected_pin() {
        let mk = |pin: &str, net: u32, name: &str, total: u64| {
            let mut p = pin_named(pin);
            p.dir = Dir::Load;
            Conn {
                pin: p,
                net: Some((net, name.into())),
                others: vec![],
                total,
                cut: false,
                bbox: Some([0, 0, 10, 10]),
            }
        };
        let mut loose = mk("Z", 0, "x", 0);
        loose.net = None;
        let rows = connection_rows(
            &[mk("A", 1, "data", 3), mk("CLK", 2, "clk_i", 900), loose],
            false,
        );
        assert_eq!(
            rows.iter()
                .map(|r| (r.pin.as_str(), r.net, r.fanout, r.hidden))
                .collect::<Vec<_>>(),
            vec![("A", 1, 3, false), ("CLK", 2, 900, true)]
        );
        assert!(!connection_rows(&[mk("CLK", 2, "clk_i", 9)], true)[0].hidden);
        assert_eq!(rows[0].bbox, Some([0, 0, 10, 10]));
    }

    #[test]
    fn the_ends_of_the_lines_carry_their_owner_names() {
        let mut other = pin(Some([50, 0]), Dir::Load);
        other.owner_name = "U388".into();
        let conn = Conn {
            pin: pin(Some([10, 20]), Dir::Driver),
            net: Some((2, "b".into())),
            others: vec![other],
            total: 1,
            cut: false,
            bbox: None,
        };
        let p = instance_plan(&[conn], false);
        assert_eq!(p.ends.len(), 1);
        assert_eq!((p.ends[0].owner.as_str(), p.ends[0].at), ("U388", [50, 0]));
    }

    #[test]
    fn a_cut_instance_says_so_and_the_layer_rows_hide_the_drawing() {
        let mut v = NetView::default();
        let _ = v.select(CID, "instance", 3);
        assert!(v.apply_connections(CID, CID, 3, vec![], true));
        assert_eq!(v.cut_text(), Some("Pins cut"));
        assert!(v.instance_plan(true).is_some());
        assert!(v.instance_plan(false).is_none());
        assert!(v.conns().is_some(), "the table stays");
    }

    #[test]
    fn the_filter_hides_clock_reset_and_power_nets_until_the_switch() {
        for (name, class) in [
            ("clk", Some(NetClass::Clock)),
            ("core/clk_i", Some(NetClass::Clock)),
            ("u_a/CLK", Some(NetClass::Clock)),
            ("clock_gate_en_clk", Some(NetClass::Clock)),
            ("rst_ni", Some(NetClass::Reset)),
            ("top/rst_n", Some(NetClass::Reset)),
            ("reset", Some(NetClass::Reset)),
            ("VDD", Some(NetClass::Power)),
            ("vssio", Some(NetClass::Power)),
            ("data_q[3]", None),
            ("u_clk_div/data", None),
            ("crsx", None),
        ] {
            assert_eq!(net_class(name), class, "{name}");
        }
        let conn = |net: u32, name: &str, dir: Dir, me: [i32; 2], other: [i32; 2]| Conn {
            pin: pin(Some(me), dir),
            net: Some((net, name.into())),
            others: vec![pin(
                Some(other),
                if dir == Dir::Driver {
                    Dir::Load
                } else {
                    Dir::Driver
                },
            )],
            total: 1,
            cut: false,
            bbox: None,
        };
        let conns = [
            conn(1, "data", Dir::Load, [10, 10], [0, 0]),
            conn(2, "clk_i", Dir::Load, [20, 10], [0, 50]),
            conn(3, "rst_ni", Dir::Load, [30, 10], [0, 90]),
        ];
        let off = instance_plan(&conns, false);
        assert_eq!(off.lines.len(), 1);
        assert_eq!(off.lines[0].net, 1);
        let hidden: Vec<(u32, bool)> = off.legend.iter().map(|l| (l.net, l.hidden)).collect();
        assert_eq!(hidden, [(1, false), (2, true), (3, true)]);
        let on = instance_plan(&conns, true);
        assert_eq!(on.lines.len(), 3);
        assert!(on.legend.iter().all(|l| !l.hidden));
        assert_eq!(on.legend[1].class, Some(NetClass::Clock));
    }

    #[test]
    fn lines_run_from_the_driver_side_to_the_load_side() {
        let input = Conn {
            pin: pin(Some([10, 10]), Dir::Load),
            net: Some((1, "a".into())),
            others: vec![
                pin(Some([50, 0]), Dir::Load),
                pin(Some([0, 0]), Dir::Driver),
            ],
            total: 2,
            cut: true,
            bbox: None,
        };
        let output = Conn {
            pin: pin(Some([10, 20]), Dir::Driver),
            net: Some((2, "b".into())),
            others: vec![pin(Some([70, 0]), Dir::Load), pin(None, Dir::Load)],
            total: 2,
            cut: false,
            bbox: None,
        };
        let p = instance_plan(&[input, output], false);
        assert_eq!(
            p.lines,
            vec![
                Line {
                    from: [0, 0],
                    to: [10, 10],
                    net: 1
                },
                Line {
                    from: [10, 20],
                    to: [70, 0],
                    net: 2
                },
            ]
        );
        assert_eq!(p.cut_nets, 1);
    }

    #[test]
    fn a_net_keeps_its_colour_slot() {
        // The same net, the same slot, however often and in whatever order it is asked.
        let a: Vec<usize> = (0..50).map(net_slot).collect();
        let b: Vec<usize> = (0..50).rev().map(net_slot).rev().collect();
        assert_eq!(a, b);
        // Neighbouring nets differ in a palette of eight.
        let distinct = (0..8)
            .map(|i| net_slot(i) % 8)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(distinct.len() >= 5, "{distinct:?}");
        // A net that is shown with others keeps the slot it has alone.
        let conns = [Conn {
            pin: pin(Some([1, 1]), Dir::Driver),
            net: Some((42, "x".into())),
            others: vec![pin(Some([5, 5]), Dir::Load)],
            total: 1,
            cut: false,
            bbox: None,
        }];
        let p = instance_plan(&conns, false);
        assert_eq!(net_slot(p.lines[0].net), net_slot(42));
    }

    #[test]
    fn an_unrouted_net_gets_a_star_and_a_big_one_the_nearest_with_a_box() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        let pins = Pins {
            pins: vec![
                pin(Some([0, 0]), Dir::Driver),
                pin(Some([100, 0]), Dir::Load),
                pin(Some([10, 0]), Dir::Load),
                pin(None, Dir::Load),
            ],
            cut: false,
        };
        assert!(v.apply_points(CID, CID, 1, pins));
        assert!(v.star(true).is_none(), "the wiring has not been read yet");
        assert!(v.apply_shapes(CID, CID, 1, None, &[], false));
        let s = v.star(true).unwrap();
        assert_eq!(s.to, vec![[10, 0], [100, 0]]);
        assert_eq!((s.more, s.bbox), (0, None));
        // Off: nothing.
        let _ = v.set_mode(FlyMode::Off);
        assert!(v.star(true).is_none());

        let mut pins = vec![pin(Some([0, 0]), Dir::Driver)];
        for i in 1..=20 {
            pins.push(pin(Some([i * 10, 5]), Dir::Load));
        }
        let s = star(&pins, 16).unwrap();
        assert_eq!(s.to.len(), 16);
        assert_eq!(s.to[0], [10, 5]);
        assert_eq!(s.more, 4);
        assert_eq!(s.bbox, Some([0, 0, 200, 5]));
    }

    #[test]
    fn a_routed_net_has_no_star_and_a_net_without_a_driver_none_either() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        let items = [shape(1, "wire", [0, 0, 100, 10])];
        let _ = v.apply_points(
            CID,
            CID,
            1,
            Pins {
                pins: vec![pin(Some([0, 0]), Dir::Driver), pin(Some([5, 5]), Dir::Load)],
                cut: false,
            },
        );
        let _ = v.apply_shapes(CID, CID, 1, None, &items, false);
        assert!(!v.unrouted() && v.star(true).is_none());
        assert!(
            star(
                &[pin(Some([0, 0]), Dir::Load), pin(Some([1, 1]), Dir::Load)],
                4
            )
            .is_none()
        );
    }

    #[test]
    fn length_per_layer_counts_wires_and_vias_apart() {
        let mut v = NetView::default();
        let _ = v.select(CID, "net", 1);
        let items = [
            shape(2, "wire", [0, 0, 100, 10]),
            shape(2, "wire", [100, 0, 110, 40]),
            shape(1, "wire", [0, 0, 5, 7]),
            shape(2, "via_cut", [0, 0, 10, 10]),
        ];
        assert!(v.apply_shapes(CID, CID, 1, None, &items, true));
        let st = v.net.unwrap().stats.unwrap();
        assert_eq!(
            st.layers
                .iter()
                .map(|l| (l.layer, l.length))
                .collect::<Vec<_>>(),
            vec![(1, 7), (2, 140)]
        );
        assert_eq!((st.vias, st.cut), (1, true));
    }

    #[test]
    fn driver_and_fanout_come_from_the_directions() {
        let mut d = pin(Some([0, 0]), Dir::Driver);
        d.label = "u1/Y".into();
        let pins = [d, pin(None, Dir::Load), pin(Some([1, 1]), Dir::Bidir)];
        assert_eq!(driver_and_fanout(&pins), (Some("u1/Y"), 2));
        assert_eq!(driver_and_fanout(&[]), (None, 0));
    }

    #[test]
    fn rows_become_pins() {
        let r = row("u1", "A", Some([3, 4]), "load");
        let p = Pin::from_row(&r);
        assert_eq!(
            (p.label.as_str(), p.point, p.dir),
            ("u1/A", Some([3, 4]), Dir::Load)
        );
        let none = Pin::from_row(&row("u1", "A", None, "weird"));
        assert_eq!((none.point, none.dir), (None, Dir::Bidir));
        let c = Conn::from_row(&ConnRow {
            pin: r,
            net: Some(NetRef {
                id: 5,
                name: "n".into(),
            }),
            others: vec![],
            others_total: 0,
            cut: false,
            bbox: None,
        });
        assert_eq!(c.net, Some((5, "n".into())));
    }

    #[test]
    fn the_toggle_cycles() {
        assert_eq!(FlyMode::Selection.next(), FlyMode::Off);
        assert_eq!(FlyMode::Off.next().label(), "selection");
    }
}
