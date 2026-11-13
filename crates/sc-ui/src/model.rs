//! What the workstation shows: nothing, a design being opened, or an open design.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "DBU coordinates and tile levels are bounded; the values are for drawing"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

use sc_tiles::TileId;
use serde_json::Value;

use crate::client::{Entry, Props};
use crate::highlight::{self, Highlight};
use crate::session::{LocalSpec, RemoteSpec, RemoteStart, Req, Resp, Session};
use crate::tiles::{
    CACHE_BYTES, CachedSource, Camera, Core, DiskCache, HttpSource, TileSource, describe,
};

/// The disk cache of tiles: bounded, one folder per content id.
const DISK_CACHE_BYTES: u64 = 4 << 30;
/// Fetch threads per pyramid.
const FETCH_WORKERS: usize = sc_tiles::http::CLIENT_CONNECTIONS;

/// The folder of the tile cache of this user.
#[must_use]
pub fn cache_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("SC_UI_CACHE") {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("Library/Caches/siliconcraft/tiles")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map_or_else(|| home.join(".cache"), PathBuf::from)
            .join("siliconcraft/tiles")
    }
}

/// The notes of the technology table of `meta`, as lines for the diagnostics panel.
fn table_notes(meta: &crate::tiles::ClientMeta) -> Vec<String> {
    meta.table_notes()
        .iter()
        .map(|d| format!("note[{}]: {}", d.code().as_str(), d.message))
        .collect()
}

/// A node of the hierarchy tree.
#[derive(Default, Clone)]
pub struct Node {
    /// The children loaded so far.
    pub items: Vec<Entry>,
    /// The cursor of the next page.
    pub next: Option<u64>,
    /// True while a page is on its way.
    pub loading: bool,
    /// True once a page has arrived.
    pub loaded: bool,
}

/// The state of the search box.
#[derive(Default)]
pub struct Search {
    /// The text.
    pub text: String,
    /// The text of the last request.
    pub asked: String,
    /// The rows.
    pub items: Vec<Entry>,
    /// The work budget cut the last search: a better match may be missing.
    pub cut: bool,
    /// The number of the last request; an older answer is dropped.
    pub seq: u64,
    /// When the text was last edited, in seconds of the frame clock: the search runs once the
    /// text has been still for a moment.
    pub edited: Option<f64>,
    /// True while an answer is on its way.
    pub loading: bool,
    /// The last error.
    pub error: Option<String>,
}

impl Search {
    /// The box was cleared: the results go, and an answer still in flight for the text before is
    /// dropped when it arrives (its sequence is stale).
    pub fn clear_results(&mut self) {
        self.items.clear();
        self.cut = false;
        self.error = None;
        self.asked.clear();
        self.loading = false;
        self.seq += 1;
    }
}

/// What the user picked on the canvas or in a list.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    /// `instance`, `pin`, ...
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The box, when known.
    pub rect: Option<[i32; 4]>,
}

/// What an answer is for.
enum Wait {
    Props,
    Search(u64),
    Tree(Option<(String, u32)>),
    NetLookup(String),
    Net,
    NetPoints {
        cid: String,
        id: u32,
    },
    NetShapes {
        cid: String,
        id: u32,
        window: Option<[i32; 4]>,
    },
    Conns {
        cid: String,
        id: u32,
    },
    Console,
    Timing,
    Ctree,
    Drc,
    /// An object asked for by its reference: its kind and full name.
    RefLookup(String, String),
}

/// What owns the Properties dock and the selection slot of the status bar: the last thing
/// selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropsOwner {
    /// An object of the canvas, the hierarchy or the search.
    Canvas,
    /// A node of the clock tree.
    ClockTree,
    /// A marker of the rule check.
    Marker,
}

/// An open design: the session, the tiles and the state of the panels.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the switches of the open design"
)]
pub struct Connected {
    /// The server.
    pub session: Session,
    /// The tiles.
    pub core: Core,
    /// The camera: centre in DBU, points per DBU.
    pub cam: Camera,
    /// The camera that fits the die.
    pub fit: Camera,
    /// False until the first frame has a size to fit to.
    pub fitted: bool,
    /// The camera move that is on its way (every "zoom to" goes through [`Connected::zoom_to`]).
    pub tween: Option<crate::kit::motion::CameraTween>,
    /// Enabled layers in paint order.
    pub mask: [bool; crate::tiles::gpu::SLOTS],
    /// The technology layers that are shown (groups of tiles), by index. The placement layers
    /// are always shown; a technology layer is fetched only when it is on.
    pub tech_on: std::collections::BTreeSet<u16>,
    /// The kinds switched off on a technology layer; they stay fetched but are not drawn or
    /// picked.
    pub tech_off: std::collections::BTreeSet<(u16, sc_tiles::Kind)>,
    /// Regular wiring and its vias are drawn and picked (on top of the layer switches).
    pub classes: crate::tiles::Classes,
    /// The rectangle of the zoom tool while it is dragged, as two screen points.
    pub zoom_drag: Option<[egui::Pos2; 2]>,
    /// The rulers on the canvas (view state, not saved).
    pub rulers: crate::ruler::Rulers,
    /// The technology layers whose fill is dense dots (a per-layer option).
    pub dense_dots: std::collections::BTreeSet<u16>,
    /// The state of the Layers tab: the one source of what is drawn, fetched and picked.
    pub layers: crate::layers::LayerState,
    /// What the state projects (`apply_layers`); `visibility()` and the mirrors below read it.
    pub proj: crate::layers::Projection,
    /// The value of `timing.show` the last projection set, to see a change made elsewhere.
    path_mirror: bool,
    /// The technology catalog of the archive on screen, for the style of the canvas.
    pub catalog: Vec<crate::view_style::TechnologyLayer>,
    /// Notes about the technology table of the archive on screen (a fallback look of a layer).
    pub table_notes: Vec<String>,
    /// Draw instance names at the finest level.
    pub labels: bool,
    /// Draw macro names at every level where they fit.
    pub macro_labels: bool,
    /// The last thing picked.
    pub pick: Option<Pick>,
    /// Its properties.
    pub props: Option<Props>,
    /// The net on the overlay.
    pub highlight: Option<Highlight>,
    /// The wires, pins and fly-lines of the selection.
    pub links: crate::netview::NetView,
    /// The timing views: state, summary, paths and the path on the canvas.
    pub timing: crate::timing::Timing,
    /// The clock tree panel: the trees, the cut, the selection.
    pub ctree: crate::ctree::ClockTree,
    /// The DRC panel: the check, the list, the picked marker.
    pub drc: crate::drc::Drc,
    /// The number of the last selection on the canvas (`crate::slot::next_selection`).
    pub canvas_at: u64,
    /// The size of the canvas in points, as of the last frame (for "zoom to").
    pub canvas_px: [f32; 2],
    /// The hierarchy, by parent.
    pub tree: HashMap<Option<(String, u32)>, Node>,
    /// The search box.
    pub search: Search,
    /// The text of the console line.
    pub console: String,
    /// The lines of the console.
    pub output: Vec<String>,
    /// Errors of this window (not of the design).
    pub errors: Vec<String>,
    /// Content id switches seen.
    pub switches: u64,
    waiting: HashMap<u64, Wait>,
    seen_version: u64,
    switches_applied: u64,
    /// The time of the frame in seconds (set by the shell), for the waits after a failure.
    pub clock: f64,
}

impl Connected {
    /// Moves the camera to `target`: animated over the camera duration, at once with reduced
    /// motion. Zoom to fit, to the selection, to a rectangle and to a property all use it.
    pub fn zoom_to(&mut self, ctx: &egui::Context, target: Camera) {
        let secs = f64::from(crate::kit::motion::camera_secs(ctx));
        if secs <= 0.0 {
            self.cam = target;
            self.tween = None;
            return;
        }
        let now = ctx.input(|i| i.time);
        self.tween = Some(crate::kit::motion::CameraTween::new(
            self.cam, target, now, secs,
        ));
        ctx.request_repaint();
    }

    /// Takes one step of the camera move; keeps the frames coming while it runs.
    pub fn step_camera(&mut self, ctx: &egui::Context) {
        if let Some(t) = self.tween {
            let now = ctx.input(|i| i.time);
            self.cam = t.at(now);
            if t.finished(now) {
                self.tween = None;
            } else {
                ctx.request_repaint();
            }
        }
    }

    /// Starts to show `session` with the tiles of its server.
    #[must_use]
    pub fn new(session: Session, repaint: Arc<dyn Fn() + Send + Sync>) -> Connected {
        let shared = session.shared();
        // A session starts with the metadata of its server (`Session::connect` checks it).
        let meta = shared
            .meta
            .clone()
            .unwrap_or_else(|| unreachable!("a session has metadata"));
        let disk = DiskCache::new(cache_dir());
        // Walking the folders of other designs is the disk's work, not the UI thread's.
        disk.prune_in_background(&meta.cid, DISK_CACHE_BYTES);
        let source: Arc<dyn TileSource> = Arc::new(CachedSource::new(
            HttpSource::new(session.api().target().clone()),
            disk,
        ));
        let core = Core::new(source, meta.clone(), FETCH_WORKERS, CACHE_BYTES, repaint);
        let w = meta.world;
        let side = w.side() as f64;
        let die = meta.die.unwrap_or([
            f64::from(w.origin[0]),
            f64::from(w.origin[1]),
            f64::from(w.origin[0]) + side,
            f64::from(w.origin[1]) + side,
        ]);
        let cam = Camera {
            center: [f64::midpoint(die[0], die[2]), f64::midpoint(die[1], die[3])],
            scale: 0.001,
        };
        let mut c = Connected {
            session,
            core,
            cam,
            fit: cam,
            fitted: false,
            tween: None,
            mask: [true; crate::tiles::gpu::SLOTS],
            tech_on: std::collections::BTreeSet::new(),
            tech_off: std::collections::BTreeSet::new(),
            classes: crate::tiles::Classes::default(),
            rulers: crate::ruler::Rulers::default(),
            zoom_drag: None,
            dense_dots: std::collections::BTreeSet::new(),
            layers: crate::layers::LayerState::new(&crate::layers::Inputs::from_meta(&meta)),
            proj: crate::layers::Projection::default(),
            path_mirror: true,
            catalog: crate::view_style::catalog_of(&meta),
            table_notes: table_notes(&meta),
            labels: true,
            macro_labels: true,
            pick: None,
            props: None,
            highlight: None,
            links: crate::netview::NetView::default(),
            timing: crate::timing::Timing::new(&meta.cid),
            ctree: crate::ctree::ClockTree::new(&meta.cid),
            drc: crate::drc::Drc::new(&meta.cid),
            canvas_at: 0,
            canvas_px: [0.0, 0.0],
            tree: HashMap::new(),
            search: Search::default(),
            console: String::new(),
            output: Vec::new(),
            errors: Vec::new(),
            switches: 0,
            waiting: HashMap::new(),
            seen_version: 0,
            switches_applied: 0,
            clock: 0.0,
        };
        c.apply_layers();
        c.ask_tree(None);
        c
    }

    /// The die (or the world) in DBU: `[x0, y0, x1, y1]`.
    #[must_use]
    pub fn die(&self) -> [f64; 4] {
        let m = self.core.meta();
        let w = m.world;
        let side = w.side() as f64;
        m.die.unwrap_or([
            f64::from(w.origin[0]),
            f64::from(w.origin[1]),
            f64::from(w.origin[0]) + side,
            f64::from(w.origin[1]) + side,
        ])
    }

    /// The content id the panels ask about: the one on screen.
    #[must_use]
    pub fn cid(&self) -> String {
        self.core.active_cid().to_owned()
    }

    fn send(&mut self, req: Req, wait: Wait) {
        let ticket = self.session.request(req);
        self.waiting.insert(ticket, wait);
    }

    /// Sends a request of the timing views to the session threads.
    pub fn send_timing(&mut self, ask: crate::timing::Ask) {
        self.send(Req::Timing(ask), Wait::Timing);
    }

    /// Sends a request of the clock tree panel to the session threads.
    pub fn send_ctree(&mut self, ask: crate::ctree::Ask) {
        self.send(Req::Ctree(ask), Wait::Ctree);
    }

    /// Sends a request of the DRC panel to the session threads.
    pub fn send_drc(&mut self, ask: crate::drc::Ask) {
        self.send(Req::Drc(ask), Wait::Drc);
    }

    /// What owns the Properties dock: the last thing selected.
    #[must_use]
    pub fn props_owner(&self) -> PropsOwner {
        let ct = if self.ctree.selected().is_some() {
            self.ctree.selected_at
        } else {
            0
        };
        let mk = if self.drc.pick.is_some() {
            self.drc.selected_at
        } else {
            0
        };
        if mk > ct.max(self.canvas_at) {
            PropsOwner::Marker
        } else if ct > self.canvas_at {
            PropsOwner::ClockTree
        } else {
            PropsOwner::Canvas
        }
    }

    /// Selects the object of a typed reference (`net:a`, `inst:u0/b`): its row is looked up by
    /// its full name, then it is selected as a click selects it.
    pub fn select_ref(&mut self, reference: &str) {
        let Some((prefix, name)) = reference.split_once(':') else {
            return;
        };
        let kind = match prefix {
            "inst" => "instance",
            "net" => "net",
            "pin" => "pin",
            "port" => "port",
            "module" => "module",
            _ => return,
        };
        let cid = self.cid();
        self.send(
            Req::Search {
                cid,
                q: name.to_owned(),
                exact: true,
            },
            Wait::RefLookup(kind.to_owned(), name.to_owned()),
        );
    }

    /// Asks for the children of `parent` (`None`: the top), from the first page.
    pub fn ask_tree(&mut self, parent: Option<(String, u32)>) {
        let node = self.tree.entry(parent.clone()).or_default();
        if node.loading {
            return;
        }
        node.loading = true;
        let cid = self.cid();
        self.send(
            Req::Hierarchy {
                cid,
                parent: parent.clone(),
                after: 0,
            },
            Wait::Tree(parent),
        );
    }

    /// Asks for the next page of the children of `parent`.
    pub fn more_tree(&mut self, parent: Option<(String, u32)>) {
        let Some(node) = self.tree.get_mut(&parent) else {
            return;
        };
        let Some(after) = node.next else { return };
        if node.loading {
            return;
        }
        node.loading = true;
        let cid = self.cid();
        self.send(
            Req::Hierarchy {
                cid,
                parent: parent.clone(),
                after,
            },
            Wait::Tree(parent),
        );
    }

    /// Runs the search of the text in the box: the best matches, not pages.
    pub fn run_search(&mut self) {
        self.search.edited = None;
        let q = self.search.text.trim().to_owned();
        if q.is_empty() {
            self.search.clear_results();
            return;
        }
        self.search.items.clear();
        self.search.cut = false;
        self.search.error = None;
        self.search.asked.clone_from(&q);
        self.search.loading = true;
        self.search.seq += 1;
        let (cid, seq) = (self.cid(), self.search.seq);
        self.send(
            Req::Search {
                cid,
                q,
                exact: false,
            },
            Wait::Search(seq),
        );
    }

    /// Selects an object: its properties arrive and, for a placed instance, its box.
    pub fn select(&mut self, kind: &str, id: u32) {
        self.canvas_at = crate::slot::next_selection();
        self.pick = Some(Pick {
            kind: kind.to_owned(),
            id,
            rect: None,
        });
        self.props = None;
        self.links_select(kind, id);
        let cid = self.cid();
        self.send(
            Req::Properties {
                cid,
                kind: kind.to_owned(),
                id,
            },
            Wait::Props,
        );
    }

    /// The selection is `kind` `id`: asks for what the canvas draws of it.
    fn links_select(&mut self, kind: &str, id: u32) {
        let cid = self.cid();
        let wants = self.links.select(&cid, kind, id);
        self.send_wants(wants);
    }

    /// Moves the fly-line toggle.
    pub fn set_fly(&mut self, mode: crate::netview::FlyMode) {
        let wants = self.links.set_mode(mode);
        self.send_wants(wants);
    }

    /// Asks for the wires of the net in the view `view` (DBU) when the ones on screen do not
    /// serve it. Called once per frame; it asks for one window at a time.
    pub fn want_window(&mut self, view: [i32; 4]) {
        let now = self.now();
        if let Some(w) = self.links.want_window(view, now) {
            self.send_wants(vec![w]);
        }
    }

    /// The time of the frame in seconds.
    fn now(&self) -> f64 {
        self.clock
    }

    fn send_wants(&mut self, wants: Vec<crate::netview::Want>) {
        use crate::netview::Want;
        for w in wants {
            match w {
                Want::Points { cid, net } => {
                    let wait = Wait::NetPoints {
                        cid: cid.clone(),
                        id: net,
                    };
                    self.send(Req::NetPoints { cid, id: net }, wait);
                }
                Want::Shapes { cid, net, window } => {
                    let wait = Wait::NetShapes {
                        cid: cid.clone(),
                        id: net,
                        window,
                    };
                    self.send(
                        Req::NetShapes {
                            cid,
                            id: net,
                            window,
                        },
                        wait,
                    );
                }
                Want::Connections { cid, inst } => {
                    let wait = Wait::Conns {
                        cid: cid.clone(),
                        id: inst,
                    };
                    self.send(Req::Connections { cid, id: inst }, wait);
                }
            }
        }
    }

    /// What is switched on, for drawing and picking.
    #[must_use]
    pub fn visibility(&self) -> crate::tiles::Visibility {
        self.proj.visibility()
    }

    /// What the analyses know now, for the counts and kinds of the Analysis overlays rows.
    fn analyses(&self) -> crate::layers::Analyses {
        crate::layers::Analyses {
            drc: self.drc.check.as_ref().map(|(_, c)| {
                (c.violations, self.drc.state().and_then(|s| s.version), {
                    // Most first, the order of By rule.
                    let mut rules: Vec<_> = c.rules.iter().collect();
                    rules.sort_by(|a, b| b.count.cmp(&a.count).then(a.code.cmp(&b.code)));
                    rules
                        .into_iter()
                        .map(|r| (r.rule.clone(), r.title.clone(), r.count))
                        .collect()
                })
            }),
            path: self.timing.path.is_some(),
            trees: self
                .ctree
                .trees
                .as_ref()
                .filter(|t| !t.is_empty())
                .map(|t| {
                    (
                        t.iter()
                            .map(|t| {
                                (
                                    t.tree,
                                    t.clocks.first().cloned().unwrap_or_else(|| t.root.clone()),
                                )
                            })
                            .collect(),
                        self.ctree.tree,
                    )
                }),
        }
    }

    /// The tile state of each technology layer for the rows: the share of the tiles of the view
    /// that are known while the layer is on and not all are, and whether all are. The work is
    /// the tiles of the view times the layers, not the size of the design.
    fn layer_tiles(&mut self) {
        let states: Vec<(String, Option<u8>, bool)> = self
            .layers
            .group(crate::layers::GroupId::Technology)
            .items
            .iter()
            .filter_map(|i| match i.what {
                crate::layers::What::Tech(g) => {
                    let (need, have) = self.core.view_tiles(&[g]);
                    let done = need > 0 && have >= need;
                    let load = (self.layers.drawn(i) && need > 0 && !done)
                        .then(|| u8::try_from(have * 100 / need).unwrap_or(100));
                    Some((i.id.clone(), load, done))
                }
                _ => None,
            })
            .collect();
        for (id, load, done) in states {
            if let Some(i) = self.layers.item_mut(&id) {
                i.load = load;
                i.cached = done;
            }
        }
    }

    /// Projects the state of the Layers tab onto what the canvas, the fetcher, picking and the
    /// analyses read. Call it once per frame and after a change of the state. A path switched
    /// on or off in the Path Inspector is taken into the state first.
    pub fn apply_layers(&mut self) {
        if self.timing.show != self.path_mirror
            && let Some(i) = self.layers.item_mut("an.path")
        {
            i.v = self.timing.show;
        }
        let a = self.analyses();
        self.layers.sync_analyses(&a);
        self.layer_tiles();
        let p = self.layers.project();
        self.mask = p.mask;
        self.tech_on = p.tech_on.clone();
        self.tech_off = p.tech_off.clone();
        self.classes = crate::tiles::Classes {
            signal: p.classes.signal,
            power: p.classes.power,
            obstructions: p.classes.obstructions,
        };
        self.dense_dots = p.dense_dots.clone();
        self.labels = p.instance_names;
        self.macro_labels = p.macro_names;
        self.links.show_net = p.net;
        self.links.show_fly = p.fly;
        self.drc.layer_on = p.drc;
        self.drc.hidden = p.drc_off_rules.clone();
        self.timing.show = p.path;
        self.path_mirror = p.path;
        self.ctree.show_sinks = p.sinks;
        if let Some(trees) = &self.ctree.trees {
            self.ctree.hidden = trees
                .iter()
                .map(|t| t.tree)
                .filter(|t| !p.cts || p.cts_off.contains(&t.to_string()))
                .collect();
        }
        self.proj = p;
    }

    /// Selects what a feature of a tile is. A wire or a via selects its net and draws it.
    pub fn select_feature(&mut self, object: u64, rect: [i32; 4]) {
        if let Some(net) = crate::tiles::net_of(object) {
            self.select("net", net);
            if let Some(p) = &mut self.pick {
                p.rect = Some(rect);
            }
            let cid = self.cid();
            self.send(Req::Net { cid, id: net }, Wait::Net);
            return;
        }
        let (kind, id) = describe(object);
        let kind = match kind {
            "Instance" => "instance",
            "Pin" => "pin",
            _ => {
                self.canvas_at = crate::slot::next_selection();
                self.pick = Some(Pick {
                    kind: kind.to_lowercase(),
                    id,
                    rect: Some(rect),
                });
                self.props = None;
                self.links.clear();
                return;
            }
        };
        self.select(kind, id);
        if let Some(p) = &mut self.pick {
            p.rect = Some(rect);
        }
    }

    /// Draws the net named `name` on the overlay.
    pub fn show_net(&mut self, name: &str) {
        let cid = self.cid();
        self.send(
            Req::Search {
                cid,
                q: name.to_owned(),
                exact: true,
            },
            Wait::NetLookup(name.to_owned()),
        );
    }

    /// Runs a line of the console: `undo`, `redo`, `cancel`, or `command-id {json params}`.
    pub fn run_console(&mut self, presets: &crate::layers::SavedPresets) {
        let line = self.console.trim().to_owned();
        if line.is_empty() {
            return;
        }
        self.console.clear();
        self.output.push(format!("> {line}"));
        // The forms of the Layers tab run in this window and never go to the command route.
        if crate::layers::is_layers_line(&line) {
            self.run_layers_line(&line, presets);
            return;
        }
        let (head, rest) = line
            .split_once(char::is_whitespace)
            .unwrap_or((line.as_str(), ""));
        let (req, text) = match head {
            "undo" => (Req::Action { redo: false }, "undo"),
            "redo" => (Req::Action { redo: true }, "redo"),
            "cancel" => (Req::Cancel, "cancel"),
            command => {
                let params: Value = if rest.trim().is_empty() {
                    Value::Object(serde_json::Map::new())
                } else {
                    match serde_json::from_str(rest) {
                        Ok(v) => v,
                        Err(e) => {
                            self.output.push(format!("parameters are not JSON: {e}"));
                            return;
                        }
                    }
                };
                (
                    Req::Command {
                        command: command.to_owned(),
                        params,
                    },
                    "command",
                )
            }
        };
        let _ = text;
        self.send(req, Wait::Console);
    }

    /// Runs a console line for the Layers tab and answers on the console. A layer that comes on
    /// says how many tiles of the view it fetches and how many are cached.
    fn run_layers_line(&mut self, line: &str, presets: &crate::layers::SavedPresets) {
        match crate::layers::parse_command(line) {
            Err(e) => self.output.push(e),
            Ok(cmd) => {
                let (mut lines, came) = self.layers.run(&cmd, presets);
                self.apply_layers();
                let groups: Vec<u16> = came
                    .iter()
                    .filter_map(|id| match self.layers.item(id).map(|i| &i.what) {
                        Some(crate::layers::What::Tech(g)) => Some(*g),
                        _ => None,
                    })
                    .collect();
                if !groups.is_empty() {
                    let (need, have) = self.core.view_tiles(&groups);
                    lines.push(format!("fetching {need} tiles, {have} cached"));
                }
                self.output.extend(lines);
            }
        }
    }

    /// Takes what the session knows and what its threads answered. Call once per frame.
    pub fn pump(&mut self) {
        let shared = self.session.shared();
        if shared.version != self.seen_version {
            self.seen_version = shared.version;
            if let (Some(meta), Some(st)) = (&shared.meta, &shared.status)
                && meta.cid != self.core.active_cid()
                && self.core.staging_cid() != Some(&meta.cid)
            {
                // The tiles that did not change stay; with an unknown set all are fetched.
                let changed: Option<Vec<TileId>> = (st.content_id == meta.cid
                    && st.previous_content_id.as_deref() == Some(self.core.active_cid()))
                .then(|| st.changed_tiles.clone())
                .flatten()
                .map(|v| {
                    v.into_iter()
                        .filter_map(|[z, x, y]| {
                            Some(TileId {
                                z: u8::try_from(z).ok()?,
                                x,
                                y,
                            })
                        })
                        .collect()
                });
                self.core.begin_switch(meta.clone(), changed.as_deref());
            }
        }
        // After a switch the selection is asked about again, in the new content id.
        if self.core.switches != self.switches_applied {
            self.switches_applied = self.core.switches;
            self.switches = self.core.switches;
            self.layers
                .rebase(&crate::layers::Inputs::from_meta(self.core.meta()));
            self.catalog = crate::view_style::catalog_of(self.core.meta());
            self.table_notes = table_notes(self.core.meta());
            self.tree.clear();
            self.ask_tree(None);
            if let Some(p) = self.pick.clone()
                && p.kind == "net"
            {
                self.links_select("net", p.id);
            }
            if let Some(p) = self.pick.clone()
                && (p.kind == "instance" || p.kind == "pin")
            {
                self.select(&p.kind, p.id);
                if let Some(q) = &mut self.pick {
                    q.rect = p.rect;
                }
            }
            if let Some(h) = self.highlight.clone() {
                let cid = self.cid();
                self.send(Req::Net { cid, id: h.net }, Wait::Net);
            }
        }
        let active = self.cid();
        self.timing.sync_cid(&active);
        self.ctree.sync_cid(&active);
        self.drc.sync_cid(&active);
        let now = self.now();
        let again = self.links.retry(now);
        self.send_wants(again);
        for (ticket, resp) in self.session.replies() {
            let Some(wait) = self.waiting.remove(&ticket) else {
                continue;
            };
            self.apply(wait, resp);
        }
        for ask in self.timing.tick(now) {
            self.send_timing(ask);
        }
        let ready = self
            .timing
            .state
            .as_ref()
            .is_some_and(|s| s.state == "ready");
        self.ctree.sync_build(
            self.timing
                .state
                .as_ref()
                .and_then(|s| s.build)
                .filter(|_| ready),
        );
        for ask in self.ctree.tick(now, ready) {
            self.send_ctree(ask);
        }
        for ask in self.drc.tick(now) {
            self.send_drc(ask);
        }
        self.apply_layers();
    }

    #[allow(clippy::too_many_lines, reason = "one arm per kind of answer")]
    fn apply(&mut self, wait: Wait, resp: Resp) {
        match (wait, resp) {
            (Wait::Props, Resp::Properties(p)) => {
                let wanted = self
                    .pick
                    .as_ref()
                    .is_some_and(|k| k.id == p.id && k.kind == p.kind);
                if wanted {
                    if let (Some(k), Some(r)) = (&mut self.pick, p.rect) {
                        k.rect = Some(r);
                    }
                    self.props = Some(p);
                }
            }
            (Wait::Search(seq), Resp::Search { items, cut }) => {
                // An answer to an older request is dropped.
                if seq == self.search.seq {
                    self.search.items = items;
                    self.search.cut = cut;
                    self.search.loading = false;
                }
            }
            (Wait::Tree(parent), Resp::Hierarchy { items, next, .. }) => {
                let node = self.tree.entry(parent).or_default();
                node.items.extend(items);
                node.next = next;
                node.loading = false;
                node.loaded = true;
            }
            (Wait::NetLookup(name), Resp::Search { items, .. }) => {
                let hit = items.iter().find(|e| e.kind == "net" && e.name == name);
                if let Some(e) = hit {
                    let cid = self.cid();
                    self.send(Req::Net { cid, id: e.id }, Wait::Net);
                } else {
                    self.errors.push(format!("net {name} was not found"));
                }
            }
            (Wait::Net, Resp::Net { id, endpoints }) => {
                self.highlight = Some(highlight::from_endpoints(id, &endpoints));
            }
            (Wait::NetPoints { .. }, Resp::NetPoints { cid, id, pins, cut }) => {
                let active = self.cid();
                let pins = crate::netview::Pins {
                    pins: pins.iter().map(crate::netview::Pin::from_row).collect(),
                    cut,
                };
                let _ = self.links.apply_points(&active, &cid, id, pins);
            }
            (
                Wait::NetShapes { .. },
                Resp::NetShapes {
                    cid,
                    id,
                    window,
                    items,
                    cut,
                },
            ) => {
                let active = self.cid();
                let _ = self
                    .links
                    .apply_shapes(&active, &cid, id, window, &items, cut);
            }
            (Wait::Conns { .. }, Resp::Connections { cid, id, rows, cut }) => {
                let active = self.cid();
                let conns = rows.iter().map(crate::netview::Conn::from_row).collect();
                let _ = self.links.apply_connections(&active, &cid, id, conns, cut);
            }
            (Wait::Console, Resp::Report(v)) => {
                self.output.push(format!(
                    "{} (recovery {}, readiness {})",
                    v["outcome"].as_str().unwrap_or("?"),
                    v["recovery"].as_str().unwrap_or("?"),
                    v["readiness"].as_str().unwrap_or("?")
                ));
                if !v["output"].is_null() {
                    self.output.push(v["output"].to_string());
                }
                for d in v["diagnostics"].as_array().into_iter().flatten() {
                    self.output.push(format!(
                        "{} {}",
                        d["code"].as_str().unwrap_or(""),
                        d["message"].as_str().unwrap_or("")
                    ));
                }
            }
            (Wait::Timing, Resp::Timing(ans)) => {
                let (now, active) = (self.now(), self.cid());
                self.timing.apply(now, &active, ans);
            }
            (Wait::Ctree, Resp::Ctree(ans)) => {
                let (now, active) = (self.now(), self.cid());
                self.ctree.apply(now, &active, ans);
            }
            (Wait::Drc, Resp::Drc(ans)) => {
                let (now, active) = (self.now(), self.cid());
                self.drc.apply(now, &active, ans);
            }
            (Wait::RefLookup(kind, name), Resp::Search { items, .. }) => {
                if let Some(e) = items.iter().find(|e| e.kind == kind && e.name == name) {
                    let id = e.id;
                    self.select(&kind, id);
                } else {
                    self.errors.push(format!("{kind} {name} was not found"));
                }
            }
            (Wait::Console, Resp::Cancelled) => self.output.push("cancel requested".into()),
            (wait, Resp::Failed(e)) => match wait {
                Wait::Console => self.output.push(e),
                Wait::Search(seq) => {
                    if seq == self.search.seq {
                        self.search.loading = false;
                        self.search.error = Some(e);
                    }
                }
                Wait::Tree(parent) => {
                    if let Some(n) = self.tree.get_mut(&parent) {
                        n.loading = false;
                    }
                }
                Wait::NetShapes { cid, id, window } => {
                    let now = self.now();
                    self.links.shapes_failed(&cid, id, window, now);
                    self.errors.push(e);
                }
                Wait::NetPoints { cid, id } => {
                    let now = self.now();
                    self.links.points_failed(&cid, id, now);
                    self.errors.push(e);
                }
                Wait::Conns { cid, id } => {
                    let now = self.now();
                    self.links.connections_failed(&cid, id, now);
                    self.errors.push(e);
                }
                _ => self.errors.push(e),
            },
            _ => {}
        }
        if self.output.len() > 1000 {
            self.output.drain(..self.output.len() - 1000);
        }
        if self.errors.len() > 200 {
            self.errors.drain(..self.errors.len() - 200);
        }
    }
}

/// The fields of the open dialog.
#[derive(Clone, Debug)]
pub struct OpenForm {
    /// 0 local, 1 remote, 2 socket.
    pub mode: usize,
    /// The `sc` program (local).
    pub sc: String,
    /// The checkpoint.
    pub checkpoint: String,
    /// Run commands on the session.
    pub live: bool,
    /// The ssh host (remote).
    pub host: String,
    /// The run directory of the server on the host.
    pub run_dir: String,
    /// Start the server on the host.
    pub start_remote: bool,
    /// The `sc` program on the host.
    pub remote_sc: String,
    /// The session directory on the host.
    pub remote_work: String,
    /// The socket (mode 2).
    pub socket: String,
}

impl Default for OpenForm {
    fn default() -> Self {
        Self {
            mode: 0,
            sc: default_sc().display().to_string(),
            checkpoint: String::new(),
            live: false,
            host: String::new(),
            run_dir: String::new(),
            start_remote: false,
            remote_sc: "sc".into(),
            remote_work: String::new(),
            socket: String::new(),
        }
    }
}

/// The `sc` next to this program, or the one on the path.
#[must_use]
pub fn default_sc() -> PathBuf {
    if let Some(p) = std::env::var_os("SC_BIN") {
        return PathBuf::from(p);
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("sc")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("sc"))
}

impl OpenForm {
    /// What the form asks for, or why it cannot be opened yet.
    ///
    /// # Errors
    /// The field that is missing.
    pub fn spec(&self) -> Result<OpenSpec, String> {
        match self.mode {
            0 => {
                if self.checkpoint.trim().is_empty() {
                    return Err("give the checkpoint".into());
                }
                Ok(OpenSpec::Local(LocalSpec {
                    sc: PathBuf::from(self.sc.trim()),
                    checkpoint: PathBuf::from(self.checkpoint.trim()),
                    live: self.live,
                }))
            }
            1 => {
                if self.host.trim().is_empty() || self.run_dir.trim().is_empty() {
                    return Err("give the host and the run directory on it".into());
                }
                let start = self.start_remote.then(|| RemoteStart {
                    sc: self.remote_sc.trim().to_owned(),
                    checkpoint: self.checkpoint.trim().to_owned(),
                    live_work: (self.live && !self.remote_work.trim().is_empty())
                        .then(|| self.remote_work.trim().to_owned()),
                });
                if self.start_remote && self.checkpoint.trim().is_empty() {
                    return Err("give the checkpoint on the host".into());
                }
                Ok(OpenSpec::Remote(RemoteSpec {
                    ssh: "ssh".into(),
                    host: self.host.trim().to_owned(),
                    run_dir: self.run_dir.trim().to_owned(),
                    start,
                }))
            }
            _ => {
                if self.socket.trim().is_empty() {
                    return Err("give the socket of the server".into());
                }
                Ok(OpenSpec::Socket(PathBuf::from(self.socket.trim())))
            }
        }
    }
}

/// What to open.
#[derive(Clone, Debug)]
pub enum OpenSpec {
    /// A server started here.
    Local(LocalSpec),
    /// A server on another machine.
    Remote(RemoteSpec),
    /// A server somebody else runs.
    Socket(PathBuf),
}

/// An open that is on its way.
pub struct Opening {
    /// What is being opened.
    pub label: String,
    /// Cancels it.
    pub cancel: Arc<AtomicBool>,
    /// The result.
    pub result: Receiver<Result<Session, String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Opening {
    /// An open that is dropped is cancelled and waited for: the thread stops the processes it
    /// started (a few seconds at most) before this returns, so none outlives the window.
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Drops values on threads of their own, so that stopping a process never waits on the UI
/// thread. Dropping the reaper waits for the threads that are still at it.
#[derive(Default)]
pub struct Reaper {
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Reaper {
    /// Drops `value` on a new thread.
    pub fn reap<T: Send + 'static>(&mut self, value: T) {
        self.threads.retain(|t| !t.is_finished());
        // If no thread starts, the closure and with it the value are dropped here.
        if let Ok(t) = std::thread::Builder::new()
            .name("reaper".into())
            .spawn(move || drop(value))
        {
            self.threads.push(t);
        }
    }

    /// The number of drops that are still running.
    #[cfg(test)]
    #[must_use]
    pub fn running(&self) -> usize {
        self.threads.iter().filter(|t| !t.is_finished()).count()
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Starts to open `spec` on a thread.
///
/// # Errors
/// If the thread cannot start.
pub fn begin_open(spec: OpenSpec, repaint: Arc<dyn Fn() + Send + Sync>) -> Result<Opening, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let label = match &spec {
        OpenSpec::Local(s) => s.checkpoint.display().to_string(),
        OpenSpec::Remote(s) => format!("{}:{}", s.host, s.run_dir),
        OpenSpec::Socket(p) => p.display().to_string(),
    };
    let c2 = Arc::clone(&cancel);
    let thread = std::thread::Builder::new()
        .name("open".into())
        .spawn(move || {
            let r = match spec {
                OpenSpec::Local(s) => Session::open_local(&s, Arc::clone(&repaint), &c2),
                OpenSpec::Remote(s) => Session::open_remote(&s, Arc::clone(&repaint), &c2),
                OpenSpec::Socket(p) => Session::open_socket(&p, Arc::clone(&repaint)),
            };
            let _ = tx.send(r);
            repaint();
        })
        .map_err(|e| format!("cannot start a thread: {e}"))?;
    Ok(Opening {
        label,
        cancel,
        result: rx,
        thread: Some(thread),
    })
}

/// The state of the workstation's design.
#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent view switches, each saved or reset on its own"
)]
pub struct Model {
    /// The canvas tool.
    pub tool: crate::app::Tool,
    /// The rulers along the top and the left edge of the canvas (a saved view preference).
    pub view_rulers: bool,
    /// Reduced motion (a saved preference): every duration is 0 and the loops stop.
    pub reduced_motion: bool,
    /// The open design.
    pub conn: Option<Connected>,
    /// A design being opened.
    pub opening: Option<Opening>,
    /// The open dialog is shown.
    pub dialog: bool,
    /// Its fields.
    pub form: OpenForm,
    /// The last error of an open.
    pub open_error: Option<String>,
    /// The saved presets of the Layers tab (the UI settings keep them).
    pub layer_presets: crate::layers::SavedPresets,
    /// Screen rectangle of the canvas last frame.
    pub last_canvas: Option<egui::Rect>,
    /// The pointer in DBU on the canvas.
    pub pointer: Option<[f64; 2]>,
    /// The canvas is to be fitted on the next frame.
    pub fit_pending: bool,
    /// Stops the processes of closed designs and cancelled opens off the UI thread.
    pub reaper: Reaper,
}

impl Model {
    /// Opens `spec` in the background; an open that is on its way is cancelled first.
    pub fn open(&mut self, spec: OpenSpec, repaint: Arc<dyn Fn() + Send + Sync>) {
        if let Some(o) = self.opening.take() {
            o.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            self.reaper.reap(o);
        }
        self.open_error = None;
        match begin_open(spec, repaint) {
            Ok(o) => self.opening = Some(o),
            Err(e) => self.open_error = Some(e),
        }
    }

    /// Takes the result of an open and the answers of the open design.
    pub fn poll(&mut self, repaint: &Arc<dyn Fn() + Send + Sync>) {
        if let Some(o) = &self.opening {
            match o.result.try_recv() {
                Ok(Ok(session)) => {
                    self.opening = None;
                    // The old design is closed (its processes stop) before the new one shows.
                    if let Some(old) = self.conn.take() {
                        let Connected { session, .. } = old;
                        self.reaper.reap(session);
                    }
                    self.conn = Some(Connected::new(session, Arc::clone(repaint)));
                    self.fit_pending = true;
                }
                Ok(Err(e)) => {
                    self.opening = None;
                    self.open_error = Some(e);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.opening = None;
                    self.open_error = Some("the open ended without a result".into());
                }
            }
        }
        if let Some(c) = &mut self.conn {
            c.pump();
        }
    }
}
