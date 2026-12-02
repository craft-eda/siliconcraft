//! The route map layer on the canvas: the demand and the capacity of the routing grid of the
//! stored global route, the group `route-groute-<build>` of the tile route, made by the job
//! `route` of the server.
//!
//! The model asks nothing itself: [`RouteMap::tick`] says what to ask and [`RouteMap::apply`]
//! takes the answers (those of another content id are dropped). The job starts when the layer is
//! switched on; its state says whether the route has a capacity (else the layer shows the demand
//! only and says so) and names the routing layers. What a tile draws (mode and layers) is the
//! `HeatView` of the Layers tab; the tiles are drawn through the bins path of the rule check
//! (`tiles::gpu::bin_instance`), the legend and the card here.

use egui::{Pos2, Rect, Ui};
use serde::Deserialize;

use sc_tiles::heat::{HeatMode, HeatTile};

use crate::client::{Api, Fail};
use crate::kit::overlay::heat::{self, HeatView};
use crate::model::Connected;
use crate::slot::Slot;
use crate::view_style::OverlayStyle;

/// The seconds between the polls of a build that runs.
pub const POLL_SECONDS: f64 = 1.0;

/// A routing layer of the route.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LayerWire {
    /// The library name.
    pub name: String,
    /// `horizontal` or `vertical`.
    #[serde(default)]
    pub direction: String,
}

/// The state of the job `route` as the server gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct StateWire {
    /// `not_run`, `running`, `ready`, `failed` or `unavailable`.
    #[serde(default)]
    pub state: String,
    /// The number of the build of a ready map: the layer is named by it.
    #[serde(default)]
    pub build: Option<u64>,
    /// What a running build is doing.
    #[serde(default)]
    pub step: Option<String>,
    /// The line of a failed or unavailable build.
    #[serde(default)]
    pub line: Option<String>,
    /// The code of a failed or unavailable build.
    #[serde(default)]
    pub code: Option<String>,
    /// Whether the route has a capacity.
    #[serde(default)]
    pub capacity: Option<bool>,
    /// The routing layers, lowest first.
    #[serde(default)]
    pub layers: Vec<LayerWire>,
}

/// A request of the route map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The state of the job.
    State {
        /// The content id.
        cid: String,
    },
    /// Starts the job (a job that has run stays).
    Start {
        /// The content id.
        cid: String,
    },
}

/// The answer to an [`Ask`].
#[derive(Clone, Debug)]
pub struct Answer {
    /// The content id asked.
    pub cid: String,
    /// What came back.
    pub reply: Result<StateWire, String>,
}

/// Answers one request; blocking.
#[must_use]
pub fn serve(api: &Api, ask: Ask) -> Answer {
    let (cid, r) = match ask {
        Ask::State { cid } => {
            let r = api.json::<StateWire>("GET", &format!("/v1/{cid}/job/route/state"), None);
            (cid, r)
        }
        Ask::Start { cid } => {
            let r = api
                .json::<serde_json::Value>(
                    "POST",
                    &format!("/v1/{cid}/job/route/rerun"),
                    Some(&serde_json::json!({})),
                )
                .and_then(|v| {
                    serde_json::from_value::<StateWire>(v["state"].clone())
                        .map_err(|e| Fail::Format(e.to_string()))
                });
            (cid, r)
        }
    };
    Answer {
        cid,
        reply: r.map_err(|e| e.to_string()),
    }
}

/// The state of the route map layer.
#[derive(Debug)]
pub struct RouteMap {
    cid: String,
    /// The state of the job, once asked.
    pub state: Option<StateWire>,
    /// The layer is on (the Layers tab sets it, with the mode and the layers).
    pub on: bool,
    /// What the tiles are drawn as.
    pub view: HeatView,
    /// The cell under the pointer: its tile and its index in it.
    pub card: Option<(std::sync::Arc<crate::tiles::Loaded>, usize)>,
    /// The pointer on the canvas, where the card goes.
    pub pointer: Option<Pos2>,
    /// The last failure of a request.
    pub failure: Option<String>,
    slot: Slot,
    started: bool,
}

impl RouteMap {
    /// The model of the design `cid`.
    #[must_use]
    pub fn new(cid: &str) -> RouteMap {
        RouteMap {
            cid: cid.to_owned(),
            state: None,
            on: false,
            view: HeatView::default(),
            card: None,
            pointer: None,
            failure: None,
            slot: Slot::default(),
            started: false,
        }
    }

    /// What to ask for at `now`. Call once a frame; it marks what it returns as on its way.
    pub fn tick(&mut self, now: f64) -> Vec<Ask> {
        if !self.slot.ready(now) {
            return Vec::new();
        }
        let cid = self.cid.clone();
        let state = self.state.as_ref().map(|s| s.state.as_str());
        let ask = match state {
            // The state is asked once on open, so the Layers tab knows the design has a route.
            None => Ask::State { cid },
            Some("not_run") if self.on && !self.started => {
                self.started = true;
                Ask::Start { cid }
            }
            Some("running" | "not_run") if self.on || self.started => Ask::State { cid },
            _ => return Vec::new(),
        };
        self.slot.inflight = true;
        vec![ask]
    }

    /// A frame is needed soon: a request waits for its time.
    #[must_use]
    pub fn needs_wake(&self, now: f64) -> bool {
        self.slot.waiting(now) || self.running()
    }

    /// A build is on its way.
    #[must_use]
    pub fn running(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| matches!(s.state.as_str(), "running"))
    }

    /// Takes an answer; one of another content id is dropped.
    pub fn apply(&mut self, now: f64, active: &str, ans: Answer) {
        if ans.cid != self.cid || self.cid != active {
            self.slot.inflight = false;
            return;
        }
        match ans.reply {
            Ok(s) => {
                self.failure = None;
                let wait = matches!(s.state.as_str(), "running" | "not_run");
                self.state = Some(s);
                if wait {
                    self.slot.later(now, POLL_SECONDS);
                } else {
                    self.slot.ok();
                }
            }
            Err(e) => {
                self.failure = Some(e);
                self.slot.fail(now, 1.0, 8.0);
            }
        }
    }

    /// The build of a ready map.
    #[must_use]
    pub fn build(&self) -> Option<u64> {
        self.state
            .as_ref()
            .filter(|s| s.state == "ready")
            .and_then(|s| s.build)
    }

    /// Whether the route has a capacity (a ready map only).
    #[must_use]
    pub fn has_capacity(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| s.state == "ready" && s.capacity == Some(true))
    }

    /// The name of the group on screen: the layer is on and the map is ready.
    #[must_use]
    pub fn group_name(&self) -> Option<String> {
        self.build()
            .filter(|_| self.on)
            .map(|b| format!("route-groute-{b}"))
    }

    /// The text of the status line of the layer, for the HUD and the Layers tab.
    #[must_use]
    pub fn status_text(&self) -> Option<String> {
        let s = self.state.as_ref()?;
        match s.state.as_str() {
            "ready" if s.capacity != Some(true) => {
                Some("No capacity recorded for this route: demand only".to_owned())
            }
            "running" => Some(format!(
                "Making the route map: {}",
                s.step.as_deref().unwrap_or("running")
            )),
            "failed" | "unavailable" => Some(s.line.clone().unwrap_or_else(|| s.state.clone())),
            _ => None,
        }
    }
}

/// The names of the layers a route map is made of, lowest first.
#[must_use]
pub fn layer_names(m: &RouteMap) -> Vec<String> {
    m.state
        .as_ref()
        .map(|s| s.layers.iter().map(|l| l.name.clone()).collect())
        .unwrap_or_default()
}

/// The parameters of the frame for the GPU, or none while the layer is off.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "the largest value is far below 2^24 in practice; r g b a are the channels"
)]
pub fn draw_params(
    m: &RouteMap,
    style: &OverlayStyle,
    max: u64,
) -> Option<crate::tiles::gpu::DrcDraw> {
    m.group_name()?;
    let mode = if m.has_capacity() {
        m.view.mode
    } else {
        HeatMode::Demand
    };
    let h = heat::hue(style, Some(mode));
    let [r, g, b, a] = h.to_srgba_unmultiplied();
    let warm = style.series.heat[1].to_srgba_unmultiplied();
    Some(crate::tiles::gpu::DrcDraw {
        colors: Vec::new(),
        hidden: 0,
        alert: [r, g, b, a].map(|v| f32::from(v) / 255.0),
        max_bin: max as f32,
        min_px: 0.0,
        line_px: 0.0,
        warm: warm.map(|v| f32::from(v) / 255.0),
        scale: heat::scale_of(mode),
        // The layout under the map is dimmed as under the clock tree layer.
        layout_dim: style
            .back
            .gamma_multiply(crate::ctree::tilelayer::LAYOUT_DIM)
            .to_srgba_unmultiplied()
            .map(|v| f32::from(v) / 255.0),
    })
}

/// The cell of the loaded route map tiles under `w` (DBU): its tile and its index.
#[must_use]
pub fn cell_at(
    c: &mut Connected,
    w: [f64; 2],
    draws: &[crate::tiles::Draw],
) -> Option<(std::sync::Arc<crate::tiles::Loaded>, usize)> {
    for dr in draws
        .iter()
        .filter(|x| x.group == crate::tiles::ROUTE_GROUP)
    {
        let Some(l) = c.core.loaded(dr.group, dr.source) else {
            continue;
        };
        if let Some(k) = l.route.as_ref().and_then(|t| t.find(w)) {
            return Some((std::sync::Arc::clone(&l), k));
        }
    }
    None
}

/// The lines of the card of a cell: its place, then for each layer on its capacity, demand and
/// overflow. A route with no capacity has the demand only.
#[must_use]
pub fn card_lines(
    t: &HeatTile,
    k: usize,
    names: &[String],
    dbu_per_um: f64,
) -> (String, Vec<String>) {
    let um = |v: i32| format!("{:.1}", f64::from(v) / dbu_per_um.max(1.0));
    let place = t.rect(k).map_or_else(String::new, |r| {
        format!(
            "x {}–{}, y {}–{} µm",
            um(r[0]),
            um(r[2]),
            um(r[1]),
            um(r[3])
        )
    });
    let lines = (0..usize::from(t.layers))
        .map(|l| {
            let name = names
                .get(l)
                .cloned()
                .unwrap_or_else(|| format!("layer {l}"));
            let (d, c) = t.at(k, 1u64 << l.min(63));
            let dem = heat::value_text(HeatMode::Demand, d, dbu_per_um);
            if t.has_cap {
                let cap = heat::value_text(
                    HeatMode::Demand,
                    c >> sc_tiles::heat::TRACK_FRAC_BITS,
                    dbu_per_um,
                );
                let over = heat::value_text(
                    HeatMode::Overflow,
                    sc_tiles::heat::value_of(
                        HeatMode::Overflow,
                        d,
                        c,
                        t.over_at(k, 1u64 << l.min(63)),
                    ),
                    dbu_per_um,
                );
                format!("{name}: capacity {cap}, demand {dem}, overflow {over}")
            } else {
                format!("{name}: demand {dem}")
            }
        })
        .collect();
    (place, lines)
}

/// The HUD of the layer: its legend, a line that says what is wrong with it, and the card of the
/// cell under the pointer.
#[allow(
    clippy::many_single_char_names,
    reason = "c the connection, z the level, l the tile and k the cell"
)]
pub fn hud(
    ui: &mut Ui,
    rect: Rect,
    flow: &mut crate::kit::hud::Flow,
    c: &mut Connected,
    style: OverlayStyle,
    z: u8,
) {
    if !c.routemap.on {
        return;
    }
    let tok = crate::kit::tokens(ui.ctx());
    if let Some(text) = c.routemap.status_text() {
        let _ = crate::kit::hud::plate(
            ui.ctx(),
            "route-status",
            Pos2::new(rect.left() + 10.0, rect.bottom() - 30.0),
            style.back,
            |ui| {
                ui.label(egui::RichText::new(text).size(11.5).color(tok.text));
            },
        );
    }
    if c.routemap.group_name().is_none() {
        return;
    }
    let mode = if c.routemap.has_capacity() {
        c.routemap.view.mode
    } else {
        HeatMode::Demand
    };
    let dbu = crate::drc::view::dbu_of(c);
    let max = c.core.heat_max(z).unwrap_or(0);
    let title = match mode {
        HeatMode::Use => "Route use",
        HeatMode::Overflow => "Route overflow",
        HeatMode::Demand => "Route demand",
    };
    if mode == HeatMode::Use {
        // The scale turns at full use: below it the cool hue, above it the warm one up to twice
        // the capacity.
        heat::legend_diverging(
            ui,
            ui.painter(),
            flow,
            title,
            (
                &heat::value_text(mode, 0, dbu),
                &heat::value_text(mode, u64::from(heat::USE_MID), dbu),
                &heat::value_text(mode, sc_tiles::heat::USE_CAP_PERMILLE, dbu),
            ),
            (style.series.heat[0], style.series.heat[1]),
            style.back,
        );
    } else {
        heat::legend(
            ui,
            ui.painter(),
            flow,
            title,
            (
                &heat::value_text(mode, 0, dbu),
                &heat::value_text(mode, max, dbu),
            ),
            heat::hue(&style, Some(mode)),
            style.back,
        );
    }
    // The card is the cell under the pointer (the canvas sets it each frame).
    let Some((l, k)) = c.routemap.card.clone() else {
        return;
    };
    let Some(t) = &l.route else { return };
    let names = layer_names(&c.routemap);
    let (place, lines) = card_lines(t, k, &names, dbu);
    let at = c
        .routemap
        .pointer
        .map_or(rect.center(), |p| Pos2::new(p.x + 14.0, p.y + 14.0));
    let _ = crate::kit::hud::plate(ui.ctx(), "route-card", at, style.back, |ui| {
        ui.set_max_width(320.0);
        ui.label(
            egui::RichText::new(&place)
                .font(crate::kit::mono(11.0))
                .color(tok.text_strong),
        );
        for l in &lines {
            ui.label(egui::RichText::new(l).size(11.5).color(tok.text));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(capacity: bool) -> StateWire {
        StateWire {
            state: "ready".into(),
            build: Some(3),
            capacity: Some(capacity),
            layers: vec![LayerWire {
                name: "met1".into(),
                direction: "horizontal".into(),
            }],
            ..StateWire::default()
        }
    }

    fn answer(cid: &str, s: StateWire) -> Answer {
        Answer {
            cid: cid.into(),
            reply: Ok(s),
        }
    }

    #[test]
    fn the_state_is_asked_once_and_the_build_starts_only_when_the_layer_is_on() {
        let mut m = RouteMap::new("c");
        assert_eq!(m.tick(0.0), vec![Ask::State { cid: "c".into() }]);
        assert!(m.tick(0.0).is_empty(), "one request at a time");
        m.apply(
            0.0,
            "c",
            answer(
                "c",
                StateWire {
                    state: "not_run".into(),
                    ..StateWire::default()
                },
            ),
        );
        // Off: nothing more is asked, so a design never builds a map nobody looks at.
        assert_eq!(m.tick(5.0), Vec::<Ask>::new());
        m.on = true;
        assert_eq!(m.tick(5.0), vec![Ask::Start { cid: "c".into() }]);
        m.apply(
            5.0,
            "c",
            answer(
                "c",
                StateWire {
                    state: "running".into(),
                    ..StateWire::default()
                },
            ),
        );
        // While it runs it is polled, no sooner than the floor.
        assert_eq!(m.tick(5.5), Vec::<Ask>::new());
        assert_eq!(m.tick(6.0), vec![Ask::State { cid: "c".into() }]);
        m.apply(6.0, "c", answer("c", ready(true)));
        assert!(m.tick(100.0).is_empty(), "a ready map is not polled");
        assert_eq!(m.group_name().as_deref(), Some("route-groute-3"));
        m.on = false;
        assert_eq!(m.group_name(), None);
    }

    #[test]
    fn an_answer_of_another_content_id_is_dropped() {
        let mut m = RouteMap::new("c");
        let _ = m.tick(0.0);
        m.apply(0.0, "c", answer("old", ready(true)));
        assert!(m.state.is_none());
        m.apply(0.0, "other", answer("c", ready(true)));
        assert!(m.state.is_none());
    }

    #[test]
    fn a_route_without_capacity_says_so_and_a_failed_request_waits_longer() {
        let mut m = RouteMap::new("c");
        m.apply(0.0, "c", answer("c", ready(false)));
        assert!(!m.has_capacity());
        assert_eq!(
            m.status_text().as_deref(),
            Some("No capacity recorded for this route: demand only")
        );
        let mut f = RouteMap::new("c");
        let _ = f.tick(0.0);
        f.apply(
            0.0,
            "c",
            Answer {
                cid: "c".into(),
                reply: Err("down".into()),
            },
        );
        assert_eq!(f.tick(0.5), Vec::<Ask>::new());
        assert_ne!(f.tick(1.0), Vec::<Ask>::new());
        assert_eq!(f.failure.as_deref(), Some("down"));
    }

    #[test]
    fn the_card_names_the_capacity_demand_and_overflow_of_each_layer() {
        let t = HeatTile {
            layers: 2,
            factor: 1,
            has_cap: true,
            first: [0, 0],
            xs: vec![0, 10_000],
            ys: vec![0, 10_000],
            cells: vec![[0, 0]],
            demand: vec![5_000, 30_000],
            cap: vec![10_000 << 8, 10_000 << 8],
            over: vec![0, 20_000 << 8],
            ..HeatTile::default()
        };
        let names = vec!["met1".to_owned(), "met2".to_owned()];
        let (place, lines) = card_lines(&t, 0, &names, 1000.0);
        assert_eq!(place, "x 0.0–10.0, y 0.0–10.0 µm");
        assert_eq!(
            lines[0],
            "met1: capacity 10.0 µm, demand 5.0 µm, overflow 0.0 µm"
        );
        assert_eq!(
            lines[1],
            "met2: capacity 10.0 µm, demand 30.0 µm, overflow 20.0 µm"
        );
        let mut bare = t;
        bare.has_cap = false;
        assert_eq!(
            card_lines(&bare, 0, &names, 1000.0).1[0],
            "met1: demand 5.0 µm"
        );
    }
}
