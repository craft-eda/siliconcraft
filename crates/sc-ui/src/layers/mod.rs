//! The state of the Layers tab: what is visible and what is selectable, per row and per kind of a
//! row, the groups, the filter, solo, the presets and the number keys. It is pure (no egui, no
//! network) and the one source of what the panel shows; `Projection` is what the canvas, the tile
//! fetcher and picking read from it. The panel (`view`) only draws it and calls these methods.

mod command;
mod filter;
mod presets;
mod project;
#[cfg(test)]
mod tests;
pub mod view;

pub use command::{is_layers as is_layers_line, parse as parse_command};
#[cfg(not(target_arch = "wasm32"))]
pub use presets::BUILTIN;
pub use presets::SavedPresets;
pub use project::Projection;

use sc_tiles::Kind;

/// The four groups of the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupId {
    Placement,
    Technology,
    Analysis,
    Hierarchy,
}

impl GroupId {
    pub const ALL: [GroupId; 4] = [
        GroupId::Placement,
        GroupId::Technology,
        GroupId::Analysis,
        GroupId::Hierarchy,
    ];

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            GroupId::Placement => "Placement",
            GroupId::Technology => "Technology",
            GroupId::Analysis => "Analysis overlays",
            GroupId::Hierarchy => "Hierarchy colours",
        }
    }
}

/// What a row stands for. It is the link to the canvas, the fetcher and the analyses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// A placement kind: one slot of the global kind mask.
    Place(Kind),
    /// Instance and macro names, drawn as text.
    Labels,
    /// A technology layer: its group of tiles.
    Tech(u16),
    Drc,
    Path,
    ClockTree,
    FlyLines,
    /// The route map: the use, the overflow or the demand of the routing grid.
    RouteMap,
}

/// How a count is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Count {
    None,
    N(u64),
    Text(String),
    NotRun,
}

/// The pattern of a layer fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    /// The pattern of the layer in the scheme (hatch forward or backward).
    Pattern,
    Dots,
}

/// One kind of a row (Pins, Wires, Obstructions; Vias; a rule; a tree).
#[derive(Clone, Debug, PartialEq)]
pub struct Sub {
    /// The key the analysis knows it by (a rule short name, a tree number); empty on a layer.
    pub key: String,
    /// The kind it switches on a technology layer; `None` for the kinds of analyses and labels.
    pub kind: Option<Kind>,
    pub name: String,
    pub v: bool,
    pub s: bool,
    /// False when the kind cannot be picked (a label).
    pub pick: bool,
    pub count: Count,
}

/// A row of a group.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the independent switches and states of one row"
)]
pub struct Item {
    /// Unique in the panel: `pl.rows`, `t.met1`, `an.drc`.
    pub id: String,
    pub name: String,
    pub what: What,
    pub v: bool,
    pub s: bool,
    /// False when the row cannot be picked (labels, fly-lines, hierarchy colours).
    pub pick: bool,
    pub open: bool,
    pub count: Count,
    /// A short note after the count (the version of a check).
    pub tag: String,
    pub subs: Vec<Sub>,
    pub fill: Fill,
    /// Opacity of the fill in percent.
    pub opacity: u8,
    pub cut: bool,
    /// For a metal: horizontal (forward hatch) or vertical; `None` for the rest.
    pub horizontal: Option<bool>,
    /// The weight of the pattern lines, 0 to 2.
    pub tier: u8,
    /// The number key of a metal, 1 to 10.
    pub key: Option<u8>,
    /// For a cut: the technology group of the metal below (its hue).
    pub below: Option<u16>,
    /// The layer has wires of special nets: the metals of the power grid.
    pub special: bool,
    /// The download size of a technology layer in bytes.
    pub bytes: Option<u64>,
    /// Tile loading in percent, while tiles arrive.
    pub load: Option<u8>,
    /// The state of a class row is mixed: some of its kinds are on, some off (Placement Pins).
    pub v_mixed: bool,
    pub s_mixed: bool,
    /// All tiles of the layer in view are in the cache.
    pub cached: bool,
    /// The bytes the tile cache holds for the layer now.
    pub held: u64,
}

impl Item {
    #[must_use]
    pub fn new(id: &str, name: &str, what: What) -> Item {
        Item {
            id: id.to_owned(),
            name: name.to_owned(),
            what,
            v: false,
            s: true,
            pick: true,
            open: false,
            count: Count::None,
            tag: String::new(),
            subs: Vec::new(),
            fill: Fill::Pattern,
            opacity: 70,
            cut: false,
            horizontal: None,
            tier: 1,
            key: None,
            below: None,
            special: false,
            bytes: None,
            load: None,
            v_mixed: false,
            s_mixed: false,
            cached: false,
            held: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: GroupId,
    pub open: bool,
    pub items: Vec<Item>,
}

/// The three classes of wiring, applied across the technology layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Classes {
    pub signal: bool,
    pub power: bool,
    pub obstructions: bool,
}

impl Default for Classes {
    fn default() -> Self {
        Classes {
            signal: true,
            power: true,
            obstructions: false,
        }
    }
}

/// A technology layer of the archive, as the state needs it.
#[derive(Clone, Debug, PartialEq)]
pub struct TechIn {
    pub group: u16,
    pub name: String,
    pub cut: bool,
    pub horizontal: Option<bool>,
    pub tier: u8,
    pub key: Option<u8>,
    pub below: Option<u16>,
    /// The layer has wires of special nets.
    pub special: bool,
    /// The kinds with content on the layer and their shape counts.
    pub kinds: Vec<(Kind, Option<u64>)>,
    pub bytes: Option<u64>,
}

/// What the archive says about the stack and the counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inputs {
    pub tech: Vec<TechIn>,
    /// The shape count of each placement kind (rows, blockages, macros, instances, I/O pins,
    /// pins), if the archive has it.
    pub place: Vec<(Kind, Option<u64>)>,
}

/// One solo: the row that is alone on screen. The rest of the state is not changed, so Restore is
/// exact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Solo {
    pub id: String,
    /// The current row before the solo.
    pub cur: Option<String>,
}

/// The state of the Layers tab.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerState {
    pub groups: Vec<Group>,
    pub classes: Classes,
    /// The filter text.
    pub q: String,
    pub solo: Option<Solo>,
    /// The built-in or saved preset that is active; any later change clears it.
    pub preset: Option<String>,
    /// The row clicked last (marked current).
    pub cur: Option<String>,
    /// The anchor of a Shift range.
    pub anchor: Option<String>,
    /// The panel is drawn in the wide variant (a dock of 600 points or more).
    pub wide: bool,
    /// The matchers of `q`, made once per text ([`LayerState::terms`]).
    pub matchers: filter::Matchers,
}

/// Which column a gesture is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Col {
    Visible,
    Selectable,
}

/// The state of a group in a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tri {
    On,
    Off,
    Mixed,
}

/// What a click does to the state: the modifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods2 {
    pub shift: bool,
    pub alt: bool,
}

const PLACE: [(&str, &str, Kind); 7] = [
    ("pl.rows", "Rows", Kind::Rows),
    ("pl.blk", "Blockages", Kind::Blockages),
    ("pl.mac", "Macros", Kind::Macros),
    ("pl.iocell", "I/O cells", Kind::IoCells),
    ("pl.inst", "Instances", Kind::Instances),
    ("pl.io", "I/O pins", Kind::IoPins),
    ("pl.pins", "Pins", Kind::Pins),
];

impl LayerState {
    /// The state of a fresh design: placement on and selectable, technology off, so only the
    /// placement tiles are fetched.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "the four groups and their rows, in the order of the panel"
    )]
    pub fn new(inputs: &Inputs) -> LayerState {
        let place = {
            let mut v: Vec<Item> = PLACE
                .iter()
                .map(|(id, name, kind)| {
                    let mut it = Item::new(id, name, What::Place(*kind));
                    it.v = true;
                    it.count = match inputs.place.iter().find(|(k, _)| k == kind) {
                        Some((_, Some(n))) => Count::N(*n),
                        _ => Count::None,
                    };
                    it
                })
                .collect();
            let mut labels = Item::new("pl.lbl", "Labels", What::Labels);
            labels.v = true;
            labels.pick = false;
            labels.count = Count::None;
            labels.subs = vec![
                Sub {
                    key: String::new(),
                    kind: None,
                    name: "Instance names".into(),
                    v: true,
                    s: false,
                    pick: false,
                    count: Count::Text("finest level".into()),
                },
                Sub {
                    key: String::new(),
                    kind: None,
                    name: "Macro names".into(),
                    v: true,
                    s: false,
                    pick: false,
                    count: match inputs.place.iter().find(|(k, _)| *k == Kind::Macros) {
                        Some((_, Some(n))) => Count::N(*n),
                        _ => Count::None,
                    },
                },
            ];
            v.push(labels);
            v
        };
        let tech = inputs
            .tech
            .iter()
            .map(|t| {
                let mut it = Item::new(&format!("t.{}", t.name), &t.name, What::Tech(t.group));
                it.cut = t.cut;
                it.horizontal = t.horizontal;
                it.tier = t.tier;
                it.key = t.key;
                it.below = t.below;
                it.special = t.special;
                it.bytes = t.bytes;
                it.opacity = crate::view_style::default_opacity(t.cut);
                let total: Option<u64> = t
                    .kinds
                    .iter()
                    .map(|(_, n)| *n)
                    .try_fold(0u64, |a, n| n.map(|n| a + n));
                it.count = total.map_or(Count::None, Count::N);
                it.subs = t
                    .kinds
                    .iter()
                    .map(|(k, n)| Sub {
                        key: String::new(),
                        kind: Some(*k),
                        name: kind_title(*k, t.cut).to_owned(),
                        v: true,
                        s: true,
                        pick: true,
                        count: n.map_or(Count::None, Count::N),
                    })
                    .collect();
                it
            })
            .collect();
        let mk = |id: &str, name: &str, what: What, v: bool| {
            let mut it = Item::new(id, name, what);
            it.v = v;
            it.count = Count::NotRun;
            it
        };
        let mut fly = Item::new("an.fly", "Fly-lines", What::FlyLines);
        fly.v = true;
        fly.pick = false;
        fly.count = Count::Text("selection".into());
        let mut state = LayerState {
            groups: vec![
                Group {
                    id: GroupId::Placement,
                    open: true,
                    items: place,
                },
                Group {
                    id: GroupId::Technology,
                    open: true,
                    items: tech,
                },
                Group {
                    id: GroupId::Analysis,
                    open: true,
                    items: vec![
                        mk("an.drc", "DRC markers", What::Drc, true),
                        mk("an.path", "Timing path", What::Path, true),
                        mk("an.cts", "Clock tree", What::ClockTree, false),
                        {
                            let mut it = mk("an.route", "Route map", What::RouteMap, false);
                            it.pick = false;
                            it
                        },
                        fly,
                    ],
                },
                Group {
                    id: GroupId::Hierarchy,
                    open: true,
                    items: Vec::new(),
                },
            ],
            classes: Classes::default(),
            q: String::new(),
            solo: None,
            preset: Some("Placement".into()),
            cur: None,
            anchor: None,
            wide: false,
            matchers: filter::Matchers::default(),
        };
        state.sync_pins();
        state
    }

    /// The Pins kind of every technology layer.
    fn pins_subs(&self) -> impl Iterator<Item = &Sub> {
        self.group(GroupId::Technology)
            .items
            .iter()
            .flat_map(|i| &i.subs)
            .filter(|s| s.kind == Some(Kind::Pins))
    }

    /// The Placement Pins row is a class switch over the Pins kind of every technology layer and
    /// has no state of its own: it reads on when some are on, mixed when they differ, and its
    /// count is their sum.
    pub(super) fn sync_pins(&mut self) {
        let (n, v, s, count) = {
            let subs: Vec<&Sub> = self.pins_subs().collect();
            let sum = subs.iter().try_fold(0u64, |a, s| match s.count {
                Count::N(n) => Some(a + n),
                _ => None,
            });
            (
                subs.len(),
                subs.iter().filter(|s| s.v).count(),
                subs.iter().filter(|s| s.s).count(),
                sum.map_or(Count::None, Count::N),
            )
        };
        if let Some(i) = self.item_mut("pl.pins")
            && n > 0
        {
            i.v = v > 0;
            i.v_mixed = v > 0 && v < n;
            i.s = s > 0;
            i.s_mixed = s > 0 && s < n;
            i.count = count;
        }
    }

    /// Sets the Pins kind of every technology layer (the class switch of Placement Pins).
    pub(super) fn push_pins(&mut self, v: Option<bool>, s: Option<bool>) {
        for g in &mut self.groups {
            if g.id != GroupId::Technology {
                continue;
            }
            for sub in g.items.iter_mut().flat_map(|i| &mut i.subs) {
                if sub.kind == Some(Kind::Pins) {
                    if let Some(v) = v {
                        sub.v = v;
                    }
                    if let (Some(s), true) = (s, sub.pick) {
                        sub.s = s;
                    }
                }
            }
        }
        self.sync_pins();
    }

    #[must_use]
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.groups
            .iter()
            .flat_map(|g| &g.items)
            .find(|i| i.id == id)
    }

    pub fn item_mut(&mut self, id: &str) -> Option<&mut Item> {
        self.groups
            .iter_mut()
            .flat_map(|g| &mut g.items)
            .find(|i| i.id == id)
    }

    /// The row whose name is `name` (technology layers by name, the rest by title).
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&Item> {
        let low = name.to_ascii_lowercase();
        self.groups
            .iter()
            .flat_map(|g| &g.items)
            .find(|i| i.name.eq_ignore_ascii_case(name) || i.id.rsplit('.').next() == Some(&low))
    }

    #[must_use]
    pub fn group(&self, g: GroupId) -> &Group {
        &self.groups[g as usize]
    }

    fn group_mut(&mut self, g: GroupId) -> &mut Group {
        &mut self.groups[g as usize]
    }

    /// The row is drawn: on and not suspended by a solo.
    #[must_use]
    pub fn drawn(&self, it: &Item) -> bool {
        match &self.solo {
            Some(s) => s.id == it.id,
            None => it.v,
        }
    }

    /// The row can be picked now: drawn, selectable and able to be picked.
    #[must_use]
    pub fn pickable(&self, it: &Item) -> bool {
        self.drawn(it) && it.pick && it.s
    }

    /// What the pointer can pick now, for the status bar: the names, in lower case, of the rows
    /// that are drawn, selectable and able to be picked, in the order of the panel. An analysis
    /// that has not run (or has no path) picks nothing, so it is left out.
    #[must_use]
    pub fn picks(&self) -> Vec<String> {
        self.groups
            .iter()
            .flat_map(|g| &g.items)
            .filter(|i| self.pickable(i))
            .filter(|i| {
                !matches!(i.count, Count::NotRun) && i.count != Count::Text("no path".into())
            })
            .map(|i| match i.what {
                What::Drc => "markers".to_owned(),
                _ => i.name.to_lowercase(),
            })
            .collect()
    }

    /// The preset to mark: none while a row is soloed (the state shown is not the preset's).
    #[must_use]
    pub fn active_preset(&self) -> Option<&str> {
        self.preset.as_deref().filter(|_| self.solo.is_none())
    }

    // ---- gestures ----

    /// Sets a column of a row. A hidden row keeps its selectable setting.
    fn set(&mut self, id: &str, col: Col, on: bool) {
        if id == "pl.pins" {
            match col {
                Col::Visible => self.push_pins(Some(on), None),
                Col::Selectable => self.push_pins(None, Some(on)),
            }
            return;
        }
        let Some(it) = self.item_mut(id) else { return };
        match col {
            Col::Visible => it.v = on,
            Col::Selectable => {
                if it.pick {
                    it.s = on;
                }
            }
        }
    }

    fn touched(&mut self) {
        self.preset = None;
    }

    /// A click on the eye or the pointer of a row, with the modifiers. Alt on the eye is solo;
    /// Shift applies the new state of the clicked row to the rows from the anchor.
    pub fn click(&mut self, id: &str, col: Col, m: Mods2) {
        if m.alt && col == Col::Visible {
            self.solo_toggle(id);
            return;
        }
        self.restore();
        let Some(it) = self.item(id) else { return };
        let now = match col {
            Col::Visible => !it.v || it.v_mixed,
            Col::Selectable => !it.s || it.s_mixed,
        };
        if m.shift
            && let Some(a) = self.anchor.clone()
            && a != id
        {
            let order = self.order();
            let (i, j) = (
                order.iter().position(|x| *x == a),
                order.iter().position(|x| x == id),
            );
            if let (Some(i), Some(j)) = (i, j) {
                let (lo, hi) = (i.min(j), i.max(j));
                for x in &order[lo..=hi] {
                    self.set(x, col, now);
                }
            }
        } else {
            self.set(id, col, now);
        }
        self.cur = Some(id.to_owned());
        self.anchor = Some(id.to_owned());
        self.touched();
    }

    /// A click on a kind row of an expanded row.
    pub fn click_sub(&mut self, id: &str, sub: usize, col: Col) {
        self.restore();
        // The modes of the route map are a choice: one is on, a click on it changes nothing.
        let mode = self
            .item(id)
            .and_then(|i| i.subs.get(sub))
            .is_some_and(|s| s.key.starts_with("mode:"));
        if mode && col == Col::Visible {
            if let Some(i) = self.item_mut(id) {
                for (k, s) in i.subs.iter_mut().enumerate() {
                    if s.key.starts_with("mode:") {
                        s.v = k == sub;
                    }
                }
            }
        } else if let Some(s) = self.item_mut(id).and_then(|i| i.subs.get_mut(sub)) {
            match col {
                Col::Visible => s.v = !s.v,
                Col::Selectable => {
                    if s.pick {
                        s.s = !s.s;
                    }
                }
            }
        }
        self.cur = Some(id.to_owned());
        self.sync_pins();
        self.touched();
    }

    /// The state of a group in a column over the rows that can take it (all rows, not only the
    /// matching ones).
    #[must_use]
    pub fn tri(&self, g: GroupId, col: Col) -> Tri {
        let items: Vec<&Item> = self
            .group(g)
            .items
            .iter()
            .filter(|i| col == Col::Visible || i.pick)
            .collect();
        let on = items
            .iter()
            .filter(|i| if col == Col::Visible { i.v } else { i.s })
            .count();
        if items.is_empty() || on == 0 {
            Tri::Off
        } else if on == items.len() {
            Tri::On
        } else {
            Tri::Mixed
        }
    }

    /// A click on a group header: every row of the group takes the opposite of the group state
    /// (mixed turns on).
    pub fn click_group(&mut self, g: GroupId, col: Col) {
        self.restore();
        let now = self.tri(g, col) != Tri::On;
        let ids: Vec<String> = self.group(g).items.iter().map(|i| i.id.clone()).collect();
        for id in ids {
            self.set(&id, col, now);
        }
        self.touched();
    }

    pub fn toggle_open(&mut self, g: GroupId) {
        let gr = self.group_mut(g);
        gr.open = !gr.open;
    }

    // ---- solo ----

    /// Solo of `id`, or Restore when it is the row that is alone already.
    pub fn solo_toggle(&mut self, id: &str) {
        if self.solo.as_ref().is_some_and(|s| s.id == id) {
            self.restore();
        } else if self.item(id).is_some() {
            let cur = match &self.solo {
                Some(s) => s.cur.clone(),
                None => self.cur.clone(),
            };
            self.solo = Some(Solo {
                id: id.to_owned(),
                cur,
            });
            self.cur = Some(id.to_owned());
        }
    }

    /// Brings the state before the solo back (nothing was changed: the solo only suspends).
    pub fn restore(&mut self) {
        if let Some(s) = self.solo.take() {
            self.cur = s.cur;
        }
    }

    // ---- number keys ----

    /// The key `n` (1 to 10) toggles the metal at that place of the stack; with Alt it is a solo
    /// of the metal. The cut above it is not touched. Returns false when no metal has the key.
    pub fn key(&mut self, n: u8, alt: bool) -> bool {
        let tech = &self.group(GroupId::Technology).items;
        let Some(pos) = tech.iter().position(|i| i.key == Some(n)) else {
            return false;
        };
        let id = tech[pos].id.clone();
        if alt {
            self.solo_toggle(&id);
            return true;
        }
        self.restore();
        let now = !self.item(&id).is_some_and(|i| i.v);
        self.set(&id, Col::Visible, now);
        self.cur = Some(id);
        self.touched();
        true
    }

    /// The number of metals with a key.
    #[must_use]
    pub fn key_count(&self) -> usize {
        self.group(GroupId::Technology)
            .items
            .iter()
            .filter(|i| i.key.is_some())
            .count()
    }

    // ---- classes ----

    pub fn set_class(&mut self, name: &str, on: bool) -> bool {
        match name.to_ascii_lowercase().as_str() {
            "signal" => self.classes.signal = on,
            "power" => self.classes.power = on,
            "obstructions" => self.classes.obstructions = on,
            _ => return false,
        }
        self.touched();
        true
    }

    // ---- fill and opacity ----

    pub fn set_fill(&mut self, id: &str, fill: Fill) {
        if let Some(it) = self.item_mut(id) {
            it.fill = fill;
        }
        self.touched();
    }

    pub fn set_opacity(&mut self, id: &str, pct: u8) {
        if let Some(it) = self.item_mut(id) {
            it.opacity = pct.min(100);
        }
        self.touched();
    }

    // ---- the row order the panel shows ----

    /// The ids of the rows in the order the panel shows them: open groups only, and with a
    /// filter the matching rows only.
    #[must_use]
    pub fn order(&self) -> Vec<String> {
        self.shown().into_iter().map(|s| s.id).collect()
    }
}

/// The title of a kind on a layer.
#[must_use]
pub fn kind_title(kind: Kind, cut: bool) -> &'static str {
    match kind {
        Kind::Pins => "Pins",
        Kind::Wires => "Wires",
        Kind::Obstructions => "Obstructions",
        Kind::Vias => "Vias",
        _ if cut => "Vias",
        _ => "Other",
    }
}

impl Inputs {
    /// The stack of an archive in library order, with the number keys of the metals, the tier of
    /// each metal (heavier lines higher in the stack), the kinds with content and, when the
    /// manifest has them, the counts and the download sizes.
    #[must_use]
    pub fn from_meta(meta: &crate::tiles::ClientMeta) -> Inputs {
        let mut groups: Vec<u16> = meta
            .groups
            .iter()
            .copied()
            .filter(|g| *g != sc_tiles::PLACEMENT)
            .collect();
        groups.sort_unstable();
        let keys = crate::panels::layer_keys(&meta.tech_routing, &meta.tech_cut);
        let metals: Vec<usize> = (0..meta.tech.len())
            .filter(|i| meta.tech_routing.get(*i).copied().unwrap_or(false))
            .collect();
        let tech = groups
            .iter()
            .map(|&g| {
                let i = usize::from(g);
                let cut = meta.tech_cut.get(i).copied().unwrap_or(false);
                let rank = metals.iter().position(|m| *m == i);
                let kinds = layer_kinds(cut);
                TechIn {
                    group: g,
                    name: meta.tech.get(i).cloned().unwrap_or_else(|| format!("L{g}")),
                    cut,
                    horizontal: rank.and_then(|_| match meta.tech_dir.get(i) {
                        Some(sc_tiles::TechDirection::Horizontal) => Some(true),
                        Some(sc_tiles::TechDirection::Vertical) => Some(false),
                        _ => None,
                    }),
                    tier: rank.map_or(1, |r| {
                        u8::try_from((r * 3 / metals.len()).min(2)).unwrap_or(2)
                    }),
                    key: keys.iter().find(|k| k.routing == g).map(|k| k.key),
                    below: cut
                        .then(|| metals.iter().rev().find(|m| **m < i).copied())
                        .flatten()
                        .and_then(|m| u16::try_from(m).ok()),
                    special: meta.tech_kinds.contains(&(g, Kind::SpecialWires)),
                    kinds: kinds.iter().map(|k| (*k, meta.kind_count(g, *k))).collect(),
                    bytes: meta.group_bytes(g),
                }
            })
            .collect();
        let place = [
            Kind::Rows,
            Kind::Blockages,
            Kind::Macros,
            Kind::IoCells,
            Kind::Instances,
            Kind::IoPins,
            Kind::Pins,
        ]
        .into_iter()
        .map(|k| (k, meta.kind_total(k)))
        .collect();
        Inputs { tech, place }
    }
}

/// The kinds a layer lists, in the order of the panel: Pins, Wires, Obstructions on a metal;
/// Vias and Obstructions on a cut. A kind without shapes is listed with a count of 0.
fn layer_kinds(cut: bool) -> &'static [Kind] {
    if cut {
        &[Kind::Vias, Kind::Obstructions]
    } else {
        &[Kind::Pins, Kind::Wires, Kind::Obstructions]
    }
}

/// The rule check: violations, version and the rules `(short name, title, count)`.
pub type DrcIn = (u64, Option<u64>, Vec<(String, String, u64)>);

/// What the route map knows: whether the route has a capacity (else its demand only), and the
/// names of the routing layers, lowest first.
pub type RouteIn = (bool, Vec<String>);

/// The kinds of heat the rows of the route map choose between: key, name and mode.
pub const ROUTE_MODES: [(&str, &str, sc_tiles::heat::HeatMode); 3] = [
    ("mode:use", "Use", sc_tiles::heat::HeatMode::Use),
    (
        "mode:overflow",
        "Overflow",
        sc_tiles::heat::HeatMode::Overflow,
    ),
    ("mode:demand", "Demand", sc_tiles::heat::HeatMode::Demand),
];

/// How far an analysis is, for the count of its row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Run {
    /// No result and none on its way ("not run").
    #[default]
    Idle,
    Running,
    Failed,
    /// A result exists (current or older); its data may still be on its way.
    Done,
}

/// What the analyses know, for the rows of the Analysis overlays group.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Analyses {
    pub drc_run: Run,
    /// The rule check: its violations, version and the rules `(short name, title, count)`.
    pub drc: Option<DrcIn>,
    /// A path is selected.
    pub path: bool,
    pub cts_run: Run,
    /// The clock trees `(number, name)` and the number of the selected one.
    pub trees: Option<(Vec<(u32, String)>, u32)>,
    /// The state of the job `route` of the server: `Done` once its map is ready (the tiles and
    /// the layers of the row are then known), `Running` while it is made, `Failed` when it
    /// failed or is unavailable, `Idle` before it was asked.
    pub route_run: Run,
    /// The route map of the design.
    pub route: Option<RouteIn>,
}

/// The count text of an analysis row that has no data (yet): "not run", "running", "failed", or
/// nothing while the data of a result is on its way.
fn run_count(run: Run) -> Count {
    match run {
        Run::Idle => Count::NotRun,
        Run::Running => Count::Text("running".into()),
        Run::Failed => Count::Text("failed".into()),
        Run::Done => Count::None,
    }
}

impl LayerState {
    /// Takes the counts, versions and kinds of the analyses. The state of a kind that was there
    /// stays; a new rule or tree starts on (a clock tree that is not the selected one starts off).
    pub fn sync_analyses(&mut self, a: &Analyses) {
        let keep = |old: &[Sub], key: &str| old.iter().find(|s| s.key == key).map(|s| (s.v, s.s));
        if let Some(i) = self.item_mut("an.drc") {
            match (&a.drc, a.drc_run) {
                (Some((total, version, rules)), Run::Done) => {
                    i.count = Count::N(*total);
                    i.tag = version.map_or_else(String::new, |v| format!("v{v}"));
                    let old = std::mem::take(&mut i.subs);
                    i.subs = rules
                        .iter()
                        .map(|(key, title, n)| {
                            let (v, s) = keep(&old, key).unwrap_or((true, true));
                            Sub {
                                key: key.clone(),
                                kind: None,
                                name: title.clone(),
                                v,
                                s,
                                pick: true,
                                count: Count::N(*n),
                            }
                        })
                        .collect();
                }
                (_, run) => {
                    i.count = run_count(run);
                    i.tag.clear();
                    if run == Run::Idle {
                        i.subs.clear();
                    }
                }
            }
        }
        if let Some(i) = self.item_mut("an.path") {
            i.count = Count::Text(if a.path { "selected" } else { "no path" }.into());
        }
        self.sync_route(a);
        if let Some(i) = self.item_mut("an.cts") {
            match (&a.trees, a.cts_run) {
                (Some((trees, selected)), Run::Done) => {
                    i.count = Count::N(trees.len() as u64);
                    let old = std::mem::take(&mut i.subs);
                    i.subs = trees
                        .iter()
                        .map(|(t, name)| {
                            let key = t.to_string();
                            let (v, s) = keep(&old, &key).unwrap_or((t == selected, true));
                            Sub {
                                key,
                                kind: None,
                                name: name.clone(),
                                v,
                                s,
                                pick: true,
                                count: Count::None,
                            }
                        })
                        .collect();
                    let (v, s) = keep(&old, "sinks").unwrap_or((true, true));
                    i.subs.push(Sub {
                        key: "sinks".into(),
                        kind: None,
                        name: "Sinks".into(),
                        v,
                        s,
                        pick: true,
                        count: Count::None,
                    });
                }
                (_, run) => {
                    i.count = run_count(run);
                    if run == Run::Idle {
                        i.subs.clear();
                    }
                }
            }
        }
    }

    /// The rows of the route map: its mode and layers, kept as the user left them.
    fn sync_route(&mut self, a: &Analyses) {
        let keep = |old: &[Sub], key: &str| old.iter().find(|s| s.key == key).map(|s| (s.v, s.s));
        if let Some(i) = self.item_mut("an.route") {
            match (&a.route, a.route_run) {
                (Some((capacity, layers)), Run::Done) => {
                    i.count =
                        Count::Text(if *capacity { "capacity" } else { "demand only" }.into());
                    let old = std::mem::take(&mut i.subs);
                    let sub = |key: String, name: String, v: bool| Sub {
                        key,
                        kind: None,
                        name,
                        v,
                        s: false,
                        pick: false,
                        count: Count::None,
                    };
                    // Without a capacity there is nothing to divide the demand by: the one mode
                    // is the demand. One mode is on, as the user left it.
                    let modes: Vec<(&str, &str)> = ROUTE_MODES
                        .iter()
                        .filter(|m| *capacity || m.0 == "mode:demand")
                        .map(|m| (m.0, m.1))
                        .collect();
                    let chosen = modes
                        .iter()
                        .find(|m| keep(&old, m.0).is_some_and(|(v, _)| v))
                        .map_or(modes[0].0, |m| m.0);
                    i.subs = modes
                        .iter()
                        .map(|(k, n)| sub((*k).to_owned(), (*n).to_owned(), *k == chosen))
                        .chain(layers.iter().enumerate().map(|(l, n)| {
                            let key = format!("layer:{l}");
                            let v = keep(&old, &key).is_none_or(|(v, _)| v);
                            sub(key, n.clone(), v)
                        }))
                        .collect();
                }
                (_, run) => {
                    i.count = run_count(run);
                    if run == Run::Idle {
                        i.subs.clear();
                    }
                }
            }
        }
    }

    /// The state for a new archive: the rows of the new stack take the state of the rows of the
    /// same id that this state had; a row the new stack lacks is dropped, a new one starts as in a
    /// fresh state. The filter, solo, classes and groups stay.
    pub fn rebase(&mut self, inputs: &Inputs) {
        let mut fresh = LayerState::new(inputs);
        for g in &mut fresh.groups {
            let old = self.group(g.id);
            g.open = old.open;
            for i in &mut g.items {
                if let Some(o) = old.items.iter().find(|x| x.id == i.id) {
                    // What the row stands for comes from the new archive (a layer index can
                    // change); the choices of the user stay.
                    (i.v, i.s, i.open, i.fill, i.opacity) = (o.v, o.s, o.open, o.fill, o.opacity);
                    for sub in &mut i.subs {
                        if let Some(x) = o.subs.iter().find(|x| x.name == sub.name) {
                            (sub.v, sub.s) = (x.v, x.s);
                        }
                    }
                }
            }
            if g.id == GroupId::Hierarchy || g.id == GroupId::Analysis {
                g.items.clone_from(&old.items);
            }
        }
        fresh.classes = self.classes;
        fresh.q = std::mem::take(&mut self.q);
        fresh.preset = self.preset.take();
        fresh.cur = self.cur.take();
        fresh.anchor = self.anchor.take();
        fresh.solo = self.solo.take().filter(|s| fresh.item(&s.id).is_some());
        fresh.sync_pins();
        *self = fresh;
    }
}
