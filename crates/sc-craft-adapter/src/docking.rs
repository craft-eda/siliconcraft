//! Stable panel identities wrapped around Craft's transactional workspace.

use crate::{
    icons,
    theme::{self, Brightness},
};
use craft_ui::docking::{
    Action, Column, DockArea, DockContent, DockOutput, DockStyle, Group, Layout, Node, Side,
    Workspace as CraftWorkspace,
};
use craft_ui::layout::{SplitAxis, SplitSize};
use serde::{Deserialize, Serialize};

/// A single instance of each native workstation panel.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Panel {
    Canvas,
    Layers,
    Hierarchy,
    Properties,
    Diagnostics,
    History,
    Metrics,
    Console,
    TimingPaths,
    SlackHistogram,
    PathInspector,
    ClockTree,
    Drc,
}

impl Panel {
    pub const ALL: [Self; 13] = [
        Self::Canvas,
        Self::Layers,
        Self::Hierarchy,
        Self::Properties,
        Self::Diagnostics,
        Self::History,
        Self::Metrics,
        Self::Console,
        Self::TimingPaths,
        Self::SlackHistogram,
        Self::PathInspector,
        Self::ClockTree,
        Self::Drc,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Canvas => "Canvas",
            Self::Layers => "Layers",
            Self::Hierarchy => "Hierarchy",
            Self::Properties => "Properties",
            Self::Diagnostics => "Diagnostics",
            Self::History => "History",
            Self::Metrics => "Metrics",
            Self::Console => "Console",
            Self::TimingPaths => "Timing Paths",
            Self::SlackHistogram => "Slack Histogram",
            Self::PathInspector => "Path Inspector",
            Self::ClockTree => "Clock Tree",
            Self::Drc => "DRC",
        }
    }

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Canvas => "canvas",
            Self::Layers => "layers",
            Self::Hierarchy => "hierarchy",
            Self::Properties => "properties",
            Self::Diagnostics => "diagnostics",
            Self::History => "history",
            Self::Metrics => "metrics",
            Self::Console => "console",
            Self::TimingPaths => "timingPaths",
            Self::SlackHistogram => "slackHistogram",
            Self::PathInspector => "pathInspector",
            Self::ClockTree => "clockTree",
            Self::Drc => "drc",
        }
    }

    #[must_use]
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Canvas => "frame",
            Self::Layers => "layers",
            Self::Hierarchy => "eda-hierarchy",
            Self::Properties => "eda-cell",
            Self::Diagnostics => "info",
            Self::History => "history",
            Self::Metrics => "chart-column",
            Self::SlackHistogram => "chart-no-axes-column",
            Self::Console => "square-dashed",
            Self::TimingPaths => "eda-timing-path",
            Self::PathInspector => "route",
            Self::ClockTree => "clock",
            Self::Drc => "octagon-alert",
        }
    }
}

/// Enforce the same canvas policy for menu actions and drag gestures.
#[must_use]
pub fn permissions(panel: &Panel) -> Permissions {
    if *panel == Panel::Canvas {
        Permissions::PROTECTED
    } else {
        Permissions::default()
    }
}

/// The width of the left dock that holds the Hierarchy tab, in points: the narrowest at which
/// the rows of depth 1 of CVA6 show the form of the mockup (the start `gen_cache_wt` and the leaf
/// `i_cache_subsystem` of the long name, the module names of the mockup's rows whole), 479 points
/// as measured by the ignored test `measure_the_default_width_of_the_dock` of `sc-ui`, plus one
/// point for the rounding of the fonts.
pub const HIERARCHY_WIDTH: f32 = 480.0;

/// The width of the left dock that earlier builds saved as the default; a saved dock of this width
/// takes [`HIERARCHY_WIDTH`], one of any other width is the user's and stays.
pub const OLD_HIERARCHY_WIDTH: f32 = 400.0;

/// The initial arrangement: center canvas, main Layers dock, iconic detail rail, bottom tabs.
#[must_use]
pub fn default_layout() -> Layout<Panel> {
    let canvas_and_bottom = Node::Split {
        axis: SplitAxis::Vertical,
        size: SplitSize::FixedSecond(282.0),
        first: Box::new(Node::Tabs {
            panels: vec![Panel::Canvas],
            active: 0,
        }),
        second: Box::new(Node::Tabs {
            panels: vec![
                Panel::TimingPaths,
                Panel::SlackHistogram,
                Panel::ClockTree,
                Panel::Drc,
                Panel::Diagnostics,
                Panel::History,
                Panel::Metrics,
                Panel::Console,
            ],
            active: 0,
        }),
    };
    let canvas_and_right = Node::Split {
        axis: SplitAxis::Horizontal,
        size: SplitSize::FixedSecond(338.0),
        first: Box::new(canvas_and_bottom),
        second: Box::new(Node::Dock {
            side: Side::End,
            columns: vec![Column::new(
                vec![Group::new(
                    vec![Panel::Properties, Panel::Layers, Panel::PathInspector],
                    1,
                )],
                300.0,
            )],
        }),
    };
    Layout {
        root: Some(Node::Split {
            axis: SplitAxis::Horizontal,
            size: SplitSize::FixedFirst(HIERARCHY_WIDTH),
            first: Box::new(Node::Dock {
                side: Side::Start,
                columns: vec![Column::new(
                    vec![Group::new(vec![Panel::Hierarchy], 0)],
                    HIERARCHY_WIDTH,
                )],
            }),
            second: Box::new(canvas_and_right),
        }),
        floating: Vec::new(),
    }
}

/// The serialized state owns only interface layout, never design data.
#[derive(Clone, Debug)]
pub struct Workspace(CraftWorkspace<Panel>);

impl Default for Workspace {
    fn default() -> Self {
        Self(CraftWorkspace::new(default_layout()))
    }
}

impl Workspace {
    #[must_use]
    pub fn layout(&self) -> &Layout<Panel> {
        &self.0.layout
    }
    #[must_use]
    pub fn locked(&self) -> bool {
        self.0.locked
    }

    /// # Errors
    /// Returns a Craft docking error if an action is invalid or disallowed.
    pub fn apply_actions(
        &mut self,
        actions: impl IntoIterator<Item = Action<Panel>>,
    ) -> Result<Vec<Panel>, DockError> {
        self.0.apply_all(actions, permissions)
    }

    /// # Errors
    /// Returns a Craft docking error if the panel cannot be opened or closed.
    pub fn set_visible(&mut self, panel: Panel, visible: bool) -> Result<(), DockError> {
        self.0
            .set_visible(panel, visible, Some(Panel::Layers), permissions)
    }

    /// Reset always selects the factory arrangement for this scaffold.
    pub fn reset(&mut self) {
        self.0 = CraftWorkspace::new(default_layout());
    }

    /// # Errors
    /// Returns an error if the workspace is invalid or cannot be encoded.
    pub fn to_json(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string(&self.0).map_err(|error| format!("workspace JSON encode: {error}"))
    }

    /// A bad file stays with its caller. The caller can display this error and offer Reset. A left
    /// dock with the Hierarchy tab at the old default width takes the new one.
    /// # Errors
    /// Returns a descriptive error for malformed, oversized, or invalid workspace data.
    pub fn from_json(source: &str) -> Result<Self, String> {
        Self::from_json_with(source, true)
    }

    /// [`Workspace::from_json`]; the old default width of the left dock is widened only with
    /// `widen_old` (a workspace saved before the default changed), so a width the user set to that
    /// value later is kept.
    /// # Errors
    /// Returns a descriptive error for malformed, oversized, or invalid workspace data.
    pub fn from_json_with(source: &str, widen_old: bool) -> Result<Self, String> {
        if source.len() > 1_048_576 {
            return Err("workspace JSON exceeds 1 MiB".into());
        }
        let value: serde_json::Value = serde_json::from_str(source)
            .map_err(|error| format!("workspace JSON decode: {error}"))?;
        check_fields(
            &value,
            "workspace",
            &["version", "layout", "hidden", "saved", "locked"],
        )?;
        check_fields(&value["layout"], "layout", &["root", "floating"])?;
        let raw: CraftWorkspace<Panel> = serde_json::from_str(source)
            .map_err(|error| format!("workspace JSON decode: {error}"))?;
        let encoded = serde_json::to_value(&raw)
            .map_err(|error| format!("workspace JSON encode: {error}"))?;
        check_roundtrip_fields(&value, &encoded, "workspace")?;
        let mut workspace = Self(raw);
        workspace.migrate_hierarchy(widen_old);
        workspace.join_new_panels();
        workspace.validate()?;
        Ok(workspace)
    }

    /// Moves the Hierarchy tab from the icon rail at the right edge, where every earlier default
    /// put it, to the left dock at [`HIERARCHY_WIDTH`]. The tab leaves any group of an iconic
    /// column of an end dock (alone or with other groups, as an earlier build saved it); an emptied
    /// group, column and dock are removed. It joins the left dock in front of its first column
    /// when the workspace has one, else a new left dock is made. A tab the user put anywhere else
    /// (a tab group, a stack, a floating window, a non-iconic column) stays where it is.
    fn migrate_hierarchy(&mut self, widen_old: bool) {
        let Some(mut root) = self.0.layout.root.take() else {
            return;
        };
        if widen_old {
            widen_old_default(&mut root);
        }
        if take_from_rail(&mut root) {
            root = drop_empty_docks(root);
            if !join_start_dock(&mut root) {
                root = Node::Split {
                    axis: SplitAxis::Horizontal,
                    size: SplitSize::FixedFirst(HIERARCHY_WIDTH),
                    first: Box::new(Node::Dock {
                        side: Side::Start,
                        columns: vec![Column::new(
                            vec![Group::new(vec![Panel::Hierarchy], 0)],
                            HIERARCHY_WIDTH,
                        )],
                    }),
                    second: Box::new(root),
                };
            }
        }
        self.0.layout.root = Some(root);
    }

    /// Places the panels a saved workspace does not know (a panel added after it was saved) where
    /// the default layout has them: in the tab group of the nearest panel before it in its
    /// default group (else after it) that the saved layout has, next to that panel, and not
    /// active. A panel whose default group has no panel in the saved layout goes to the group of
    /// the canvas's bottom tabs if it can, else to the group that holds the canvas.
    fn join_new_panels(&mut self) {
        let defaults = panel_lists(default_layout().root.as_ref());
        for panel in Panel::ALL {
            let known = self.0.layout.contains(&panel)
                || self.0.hidden.iter().any(|(hidden, _)| *hidden == panel);
            if known {
                continue;
            }
            let Some(group) = defaults.iter().find(|g| g.contains(&panel)) else {
                continue;
            };
            let at = group.iter().position(|p| *p == panel).unwrap_or(0);
            // The neighbours in the default group, the nearest first: those before, then after.
            let before = group[..at].iter().rev().map(|p| (*p, true));
            let after = group[at + 1..].iter().map(|p| (*p, false));
            let mut placed = false;
            for (n, insert_after) in before.chain(after) {
                if let Some((list, active)) = list_with(self.0.layout.root.as_mut(), n) {
                    let i = list.iter().position(|p| *p == n).unwrap_or(0);
                    let at = if insert_after { i + 1 } else { i };
                    list.insert(at, panel);
                    // The tab that was active stays active.
                    if at <= *active {
                        *active += 1;
                    }
                    placed = true;
                    break;
                }
            }
            if !placed
                && let Some((list, _)) = list_with(self.0.layout.root.as_mut(), Panel::Canvas)
            {
                list.push(panel);
            }
        }
    }

    fn validate(&self) -> Result<(), String> {
        self.0
            .validate()
            .map_err(|error| format!("workspace layout: {error}"))?;
        let canvas_in_root = self
            .0
            .layout
            .root
            .as_ref()
            .is_some_and(|root| node_contains(root, Panel::Canvas));
        if !canvas_in_root {
            return Err("workspace canvas must stay docked".into());
        }
        if self
            .0
            .hidden
            .iter()
            .any(|(panel, _)| *panel == Panel::Canvas)
        {
            return Err("workspace canvas cannot be hidden".into());
        }
        for panel in Panel::ALL {
            if !self.0.layout.contains(&panel)
                && !self.0.hidden.iter().any(|(hidden, _)| *hidden == panel)
            {
                return Err(format!("workspace panel {} is missing", panel.id()));
            }
        }
        if self.0.saved.is_some() {
            return Err("workspace saved layout is unsupported".into());
        }
        Ok(())
    }
}

// Derive the accepted fields from Craft's serializer so nested schema changes
// cannot silently discard preferences or supply unreported defaults.
fn check_roundtrip_fields(
    source: &serde_json::Value,
    encoded: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    match (source, encoded) {
        (serde_json::Value::Object(source), serde_json::Value::Object(encoded)) => {
            for key in source.keys() {
                if !encoded.contains_key(key) {
                    return Err(format!("unknown {path} field `{key}`"));
                }
            }
            for (key, value) in encoded {
                let original = source
                    .get(key)
                    .ok_or_else(|| format!("missing {path} field `{key}`"))?;
                check_roundtrip_fields(original, value, &format!("{path}/{key}"))?;
            }
        }
        (serde_json::Value::Array(source), serde_json::Value::Array(encoded)) => {
            for (index, (original, value)) in source.iter().zip(encoded).enumerate() {
                check_roundtrip_fields(original, value, &format!("{path}/{index}"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_fields(value: &serde_json::Value, name: &str, allowed: &[&str]) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{name} must be an object"))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown {name} field `{key}`"));
        }
    }
    for key in allowed {
        if !object.contains_key(*key) {
            return Err(format!("missing {name} field `{key}`"));
        }
    }
    Ok(())
}

/// Removes the Hierarchy tab from every iconic column of an end dock; says whether it was there.
fn take_from_rail(node: &mut Node<Panel>) -> bool {
    match node {
        Node::Split { first, second, .. } => {
            let a = take_from_rail(first);
            take_from_rail(second) || a
        }
        Node::Dock {
            side: Side::End,
            columns,
        } => {
            let mut found = false;
            for column in columns.iter_mut().filter(|c| c.iconic) {
                for group in &mut column.groups {
                    if let Some(i) = group.panels.iter().position(|p| *p == Panel::Hierarchy) {
                        group.panels.remove(i);
                        if i < group.active || group.active >= group.panels.len() {
                            group.active = group.active.saturating_sub(1);
                        }
                        found = true;
                    }
                }
                column.groups.retain(|g| !g.panels.is_empty());
            }
            columns.retain(|c| !c.groups.is_empty());
            found
        }
        _ => false,
    }
}

/// The left dock that holds the Hierarchy tab and still has the old default width
/// ([`OLD_HIERARCHY_WIDTH`], its split and its column) takes [`HIERARCHY_WIDTH`]; a width the user
/// set is kept.
fn widen_old_default(node: &mut Node<Panel>) {
    let old = |w: f32| (w - OLD_HIERARCHY_WIDTH).abs() < 0.5;
    let holds = |n: &Node<Panel>| {
        matches!(n, Node::Dock { side: Side::Start, columns }
            if columns.iter().any(|c| c.groups.iter().any(|g| g.panels.contains(&Panel::Hierarchy))))
    };
    match node {
        Node::Split {
            size,
            first,
            second,
            ..
        } => {
            if holds(first)
                && let SplitSize::FixedFirst(w) = size
                && old(*w)
            {
                *w = HIERARCHY_WIDTH;
            }
            widen_old_default(first);
            widen_old_default(second);
        }
        Node::Dock {
            side: Side::Start,
            columns,
        } => {
            for c in columns.iter_mut().filter(|c| {
                old(c.width)
                    && c.groups
                        .iter()
                        .any(|g| g.panels.contains(&Panel::Hierarchy))
            }) {
                c.width = HIERARCHY_WIDTH;
            }
        }
        _ => {}
    }
}

/// A split whose side is a dock without columns becomes its other side.
fn drop_empty_docks(node: Node<Panel>) -> Node<Panel> {
    let empty = |n: &Node<Panel>| matches!(n, Node::Dock { columns, .. } if columns.is_empty());
    match node {
        Node::Split {
            axis,
            size,
            first,
            second,
        } => {
            let first = drop_empty_docks(*first);
            let second = drop_empty_docks(*second);
            if empty(&first) {
                second
            } else if empty(&second) {
                first
            } else {
                Node::Split {
                    axis,
                    size,
                    first: Box::new(first),
                    second: Box::new(second),
                }
            }
        }
        other => other,
    }
}

/// Puts the Hierarchy tab in front of the first non-iconic column of the left dock (a new column
/// when every column is iconic), at least [`HIERARCHY_WIDTH`] wide; false when there is no left
/// dock.
fn join_start_dock(node: &mut Node<Panel>) -> bool {
    match node {
        Node::Split {
            size,
            first,
            second,
            ..
        } => {
            if join_start_dock(first) {
                if matches!(
                    **first,
                    Node::Dock {
                        side: Side::Start,
                        ..
                    }
                ) && let SplitSize::FixedFirst(w) = size
                {
                    *w = w.max(HIERARCHY_WIDTH);
                }
                true
            } else {
                join_start_dock(second)
            }
        }
        Node::Dock {
            side: Side::Start,
            columns,
        } => {
            let group = Group::new(vec![Panel::Hierarchy], 0);
            if let Some(column) = columns.iter_mut().find(|c| !c.iconic) {
                column.groups.insert(0, group);
                column.width = column.width.max(HIERARCHY_WIDTH);
            } else {
                columns.insert(0, Column::new(vec![group], HIERARCHY_WIDTH));
            }
            true
        }
        _ => false,
    }
}

/// The panel lists of the tab groups of `layout`, for the tests.
#[cfg(test)]
pub(crate) fn panel_lists_for_test(layout: &Layout<Panel>) -> Vec<Vec<Panel>> {
    panel_lists(layout.root.as_ref())
}

/// The panel lists of the tab groups of a layout (tabs and dock groups), in tree order.
fn panel_lists(root: Option<&Node<Panel>>) -> Vec<Vec<Panel>> {
    let mut out = Vec::new();
    let mut pending: Vec<&Node<Panel>> = root.into_iter().collect();
    while let Some(node) = pending.pop() {
        match node {
            Node::Split { first, second, .. } => {
                pending.push(second);
                pending.push(first);
            }
            Node::Tabs { panels, .. } => out.push(panels.clone()),
            Node::Dock { columns, .. } => {
                out.extend(
                    columns
                        .iter()
                        .flat_map(|c| &c.groups)
                        .map(|g| g.panels.clone()),
                );
            }
            _ => {}
        }
    }
    out
}

/// The panel list and the active tab of the tab group (tabs or a dock group) that holds `target`.
fn list_with(
    root: Option<&mut Node<Panel>>,
    target: Panel,
) -> Option<(&mut Vec<Panel>, &mut usize)> {
    let mut pending: Vec<&mut Node<Panel>> = root.into_iter().collect();
    while let Some(node) = pending.pop() {
        match node {
            Node::Split { first, second, .. } => {
                pending.push(second);
                pending.push(first);
            }
            Node::Tabs { panels, active } => {
                if panels.contains(&target) {
                    return Some((panels, active));
                }
            }
            Node::Dock { columns, .. } => {
                for g in columns.iter_mut().flat_map(|c| c.groups.iter_mut()) {
                    if g.panels.contains(&target) {
                        return Some((&mut g.panels, &mut g.active));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn node_contains(root: &Node<Panel>, target: Panel) -> bool {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        match node {
            Node::Split { first, second, .. } => {
                pending.push(second);
                pending.push(first);
            }
            Node::Tabs { panels, .. } => {
                if panels.contains(&target) {
                    return true;
                }
            }
            Node::Stack { entries } => {
                if entries.iter().any(|entry| entry.panel == target) {
                    return true;
                }
            }
            Node::Dock { columns, .. } => {
                if columns
                    .iter()
                    .flat_map(|column| &column.groups)
                    .any(|group| group.panels.contains(&target))
                {
                    return true;
                }
            }
            _ => return false,
        }
    }
    false
}

/// Draw the shared dock. The app owns panel bodies and applies returned actions.
pub fn show(
    ui: &mut egui::Ui,
    workspace: &Workspace,
    content: &mut impl DockContent<Panel>,
) -> DockOutput<Panel> {
    show_with(
        ui,
        workspace,
        content,
        Brightness::default(),
        DockView::default(),
    )
}

/// Session state for Craft's maximize and iconic flyout controls.
#[derive(Clone, Copy, Debug)]
pub struct DockView {
    pub maximized: Option<Panel>,
    pub auto_collapse: bool,
    pub raise: Option<Panel>,
}

impl Default for DockView {
    fn default() -> Self {
        Self {
            maximized: None,
            auto_collapse: true,
            raise: None,
        }
    }
}

/// Draw the shared Craft dock and return structural actions and chrome events.
pub fn show_with(
    ui: &mut egui::Ui,
    workspace: &Workspace,
    content: &mut impl DockContent<Panel>,
    brightness: Brightness,
    view: DockView,
) -> DockOutput<Panel> {
    let t = theme::tokens(brightness);
    let mut style = DockStyle::from_ui(ui);
    style.tab_height = 33.0;
    style.background = t.panel;
    style.tab_background = t.tab_strip;
    style.active_background = t.button;
    style.text = t.text_strong;
    style.inactive_text = t.text_dim;
    style.border = egui::Stroke::new(1.0, t.border);
    style.floating_background = t.panel;
    style.floating_stroke = egui::Stroke::new(1.0, t.border);
    // Dock hover/focus outlines follow the neutral source chrome; app selection keeps coral.
    style.accent = t.text_dim;
    style.blocked_dim = t.panel.gamma_multiply(0.6);
    style.side_edge_zones = false;
    style.new_dock_zones = true;
    style.float_on_empty_drop = true;
    let mut area = DockArea::new(egui::Id::unique("siliconcraft-workspace"))
        .locked(workspace.locked())
        .auto_collapse_iconic(view.auto_collapse)
        .maximized(view.maximized);
    if let Some(panel) = view.raise {
        area = area.raise_panel(panel);
    }
    let mut output = area.show_content(
        ui,
        workspace.layout(),
        &style,
        &mut IconContent {
            inner: content,
            brightness,
            view,
        },
    );
    drain_header_action(ui.ctx(), &mut output);
    output
}

fn drain_header_action(ctx: &egui::Context, output: &mut DockOutput<Panel>) {
    let request = ctx.data_mut(|data| {
        let request = data.get_temp::<HeaderAction>(header_action_id());
        data.remove::<HeaderAction>(header_action_id());
        request
    });
    match request {
        Some(HeaderAction::ToggleMaximize(panel)) => {
            output.events.push(DockEvent::ToggleMaximize { panel });
        }
        Some(HeaderAction::ToggleAutoCollapse) => output.events.push(DockEvent::ToggleAutoCollapse),
        Some(HeaderAction::Close(panel)) => output.actions.push(Action::Close { panel }),
        None => {}
    }
}

struct IconContent<'a, C> {
    inner: &'a mut C,
    brightness: Brightness,
    view: DockView,
}

#[derive(Clone)]
enum HeaderAction {
    ToggleMaximize(Panel),
    ToggleAutoCollapse,
    Close(Panel),
}

fn header_action_id() -> egui::Id {
    egui::Id::unique("siliconcraft-dock-header-action")
}

fn queue_header_action(ctx: &egui::Context, action: HeaderAction) {
    ctx.data_mut(|data| data.insert_temp(header_action_id(), action));
    ctx.request_repaint();
}

pub(crate) fn queue_maximize_menu_action(ctx: &egui::Context, panel: Panel) {
    queue_header_action(ctx, HeaderAction::ToggleMaximize(panel));
}

fn header_icon(
    ui: &mut egui::Ui,
    panel: Panel,
    name: &str,
    label: &str,
    x: f32,
    t: &theme::Tokens,
) -> egui::Response {
    let rect = egui::Rect::from_center_size(
        egui::pos2(x, ui.max_rect().center().y),
        egui::vec2(16.0, 16.0),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with((panel.id(), name)),
        egui::Sense::click(),
    );
    icons::paint(
        ui,
        name,
        rect.shrink(1.0),
        if response.hovered() {
            t.text_strong
        } else {
            t.text_dim
        },
    );
    response.on_hover_text(label)
}

impl<C: DockContent<Panel>> DockContent<Panel> for IconContent<'_, C> {
    fn window_drawn(&mut self, ui: &mut egui::Ui) {
        self.inner.window_drawn(ui);
        crate::menu::close_detached_window(ui.ctx());
    }

    fn body(&mut self, ui: &mut egui::Ui, panel: &Panel) {
        if *panel == Panel::Canvas {
            document_strip(ui, self.brightness, &self.inner.logical_label(panel));
            self.inner.body(ui, panel);
            return;
        }
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 6,
                bottom: 6,
            })
            .show(ui, |ui| {
                if matches!(panel, Panel::Hierarchy | Panel::PathInspector) {
                    ui.set_min_height(ui.available_height());
                }
                self.inner.body(ui, panel);
            });
    }
    fn logical_label(&self, panel: &Panel) -> String {
        if *panel == Panel::Canvas {
            self.inner.logical_label(panel)
        } else {
            panel.label().into()
        }
    }
    fn permissions(&self, panel: &Panel) -> Permissions {
        permissions(panel)
    }
    fn limits(&self, panel: &Panel) -> craft_ui::docking::PanelLimits {
        self.inner.limits(panel)
    }
    fn icon(&self, panel: &Panel) -> Option<egui::ImageSource<'static>> {
        Some(icons::source(panel.icon_name()))
    }
    fn floating_size(&self, panel: &Panel) -> Option<egui::Vec2> {
        match panel {
            Panel::PathInspector => Some(egui::vec2(640.0, 900.0)),
            Panel::Hierarchy => Some(egui::vec2(300.0, 900.0)),
            Panel::Properties => Some(egui::vec2(640.0, 640.0)),
            _ => self.inner.floating_size(panel),
        }
    }
    fn allow_native(&self, panel: &Panel) -> bool {
        self.inner.allow_native(panel)
    }
    fn group_header_width(
        &self,
        _panels: &[Panel],
        active: &Panel,
        _floating: bool,
        _strip_width: f32,
    ) -> f32 {
        panel_group_header_width(*active)
    }
    fn group_header(
        &mut self,
        ui: &mut egui::Ui,
        _panels: &[Panel],
        active: &Panel,
        floating: bool,
    ) {
        let t = theme::tokens(self.brightness);
        let rect = egui::Rect::from_center_size(ui.max_rect().center(), egui::vec2(16.0, 16.0));
        let menu = header_icon(ui, *active, "menu", "Panel menu", rect.center().x, &t);
        egui::Popup::menu(&menu).show(|ui| {
            if !floating {
                let label = if self.view.maximized == Some(*active) {
                    "Restore Frame Size"
                } else {
                    "Maximize Frame"
                };
                if ui.button(label).clicked() {
                    queue_maximize_menu_action(ui.ctx(), *active);
                    ui.close();
                }
            }
            if ui
                .checkbox(&mut self.view.auto_collapse, "Auto-Collapse Iconic Panels")
                .clicked()
            {
                queue_header_action(ui.ctx(), HeaderAction::ToggleAutoCollapse);
                ui.close();
            }
            if ui.button("Close Panel").clicked() {
                queue_header_action(ui.ctx(), HeaderAction::Close(*active));
                ui.close();
            }
        });
    }
}

fn panel_group_header_width(active: Panel) -> f32 {
    if active == Panel::Canvas { 0.0 } else { 28.0 }
}

/// The active document tab inside the protected, stripless canvas frame.
fn document_strip(ui: &mut egui::Ui, brightness: Brightness, title: &str) {
    let t = theme::tokens(brightness);
    let (strip, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 35.0), egui::Sense::hover());
    ui.painter().rect_filled(strip, 0.0, t.tab_strip);
    ui.painter().line_segment(
        [strip.left_bottom(), strip.right_bottom()],
        egui::Stroke::new(1.0, t.border),
    );
    let tab = egui::Rect::from_min_size(strip.min, egui::vec2(188.0_f32.min(strip.width()), 34.0));
    ui.painter().rect_filled(tab, 0.0, t.panel);
    ui.painter().line_segment(
        [tab.right_top(), tab.right_bottom()],
        egui::Stroke::new(1.0, t.border),
    );
    let label = ui
        .painter()
        .layout_no_wrap(title.into(), theme::semibold(12.5), t.text_strong);
    let close_before_title = cfg!(target_os = "macos");
    let (close_x, title_left) = document_tab_positions(tab, close_before_title);
    let title_right = if close_before_title {
        tab.right() - 8.0
    } else {
        close_x - 12.0
    };
    ui.painter()
        .with_clip_rect(egui::Rect::from_min_max(
            egui::pos2(title_left, tab.top()),
            egui::pos2(title_right.max(title_left), tab.bottom()),
        ))
        .galley(
            egui::pos2(title_left, tab.center().y - label.size().y / 2.0),
            label,
            t.text_strong,
        );
    let close =
        egui::Rect::from_center_size(egui::pos2(close_x, tab.center().y), egui::vec2(12.0, 12.0));
    let response = ui.interact(
        close.expand(3.0),
        ui.scope_id().with("close-document"),
        egui::Sense::click(),
    );
    icons::paint(
        ui,
        "x",
        close,
        if response.hovered() {
            t.text_strong
        } else {
            t.icon
        },
    );
    if response.on_hover_text("Close window").clicked() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

pub use craft_ui::docking::DockContent as PanelContent;
pub use craft_ui::docking::DockOutput as PanelOutput;
pub use craft_ui::docking::{DockError, DockEvent, Permissions};

fn document_tab_positions(tab: egui::Rect, close_before_title: bool) -> (f32, f32) {
    if close_before_title {
        (tab.left() + 16.0, tab.left() + 32.0)
    } else {
        (tab.right() - 16.0, tab.left() + 14.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn document_strip_uses_the_current_panel_document_title() {
        struct Current;
        impl DockContent<Panel> for Current {
            fn body(&mut self, _ui: &mut egui::Ui, _panel: &Panel) {}
            fn logical_label(&self, _panel: &Panel) -> String {
                "source-place.sckpt".into()
            }
        }
        fn texts(shape: &egui::Shape, output: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => output.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        texts(shape, output);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        icons::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            IconContent {
                inner: &mut Current,
                brightness: Brightness::default(),
                view: DockView::default(),
            }
            .body(ui, &Panel::Canvas);
        });
        output.textures_delta.clear();
        let mut labels = Vec::new();
        for shape in output.shapes {
            texts(&shape.shape, &mut labels);
        }
        assert!(
            labels.iter().any(|label| label == "source-place.sckpt"),
            "actual labels: {labels:?}"
        );
        assert!(!labels.iter().any(|label| label == "placed.scdb"));
    }

    #[test]
    fn detached_close_shortcut_is_consumed_in_its_viewport() {
        struct Empty;
        impl DockContent<Panel> for Empty {
            fn body(&mut self, _ui: &mut egui::Ui, _panel: &Panel) {}
        }
        let ctx = egui::Context::default();
        let child = egui::ViewportId::from_hash_of("detached-shortcut-test");
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        let open = key(egui::Key::O);
        let mut remaining = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                viewport_id: child,
                viewports: [(child, egui::ViewportInfo::default())]
                    .into_iter()
                    .collect(),
                events: vec![open.clone(), key(egui::Key::W)],
                ..Default::default()
            },
            |ui| {
                IconContent {
                    inner: &mut Empty,
                    brightness: Brightness::default(),
                    view: DockView::default(),
                }
                .window_drawn(ui);
                remaining = ui.input(|input| input.events.clone());
            },
        );
        output.textures_delta.clear();
        assert_eq!(remaining, vec![open]);
        assert!(
            output
                .viewport_output
                .get(&child)
                .is_some_and(|viewport| viewport.commands.contains(&egui::ViewportCommand::Close))
        );
        assert!(
            !output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|viewport| viewport.commands.contains(&egui::ViewportCommand::Close))
        );
    }

    #[test]
    fn saved_workspace_rejects_nested_unknown_and_missing_fields() {
        let source = Workspace::default().to_json().expect("encode workspace");
        let original: serde_json::Value = serde_json::from_str(&source).expect("workspace JSON");
        for path in [
            "/layout/root/Split",
            "/layout/root/Split/second/Split/second/Dock/columns/0",
            "/layout/root/Split/second/Split/second/Dock/columns/0/groups/0",
        ] {
            let mut value = original.clone();
            value
                .pointer_mut(path)
                .expect("nested object")
                .as_object_mut()
                .expect("object")
                .insert("future".into(), serde_json::json!(true));
            let error = Workspace::from_json(&value.to_string()).expect_err("unknown field");
            assert_eq!(error, format!("unknown workspace{path} field `future`"));
        }
        let mut value = original;
        let path = "/layout/root/Split/second/Split/second/Dock/columns/0";
        value
            .pointer_mut(path)
            .expect("column")
            .as_object_mut()
            .expect("object")
            .remove("iconic");
        assert_eq!(
            Workspace::from_json(&value.to_string()).expect_err("missing field"),
            format!("missing workspace{path} field `iconic`")
        );
    }

    #[test]
    fn floating_hierarchy_moves_resizes_and_returns_to_dock() {
        let mut workspace = Workspace::default();
        workspace
            .apply_actions([Action::Float {
                panel: Panel::Hierarchy,
                rect: [300.0, 150.0, 300.0, 400.0],
            }])
            .expect("float hierarchy");
        assert_eq!(
            workspace.layout().floating[0].rect,
            [300.0, 150.0, 300.0, 400.0]
        );
        workspace
            .apply_actions([Action::MoveFloating {
                panel: Panel::Hierarchy,
                rect: [200.0, 100.0, 420.0, 640.0],
            }])
            .expect("move and resize hierarchy");
        assert_eq!(
            workspace.layout().floating[0].rect,
            [200.0, 100.0, 420.0, 640.0]
        );
        let saved = Workspace::from_json(&workspace.to_json().expect("save workspace"))
            .expect("restore workspace");
        assert_eq!(
            saved.layout().floating[0].rect,
            [200.0, 100.0, 420.0, 640.0]
        );
        workspace
            .apply_actions([Action::Move {
                panel: Panel::Hierarchy,
                anchor: Panel::PathInspector,
                placement: craft_ui::docking::Placement::Tab {
                    before: Some(Panel::PathInspector),
                },
            }])
            .expect("dock hierarchy");
        assert_eq!(workspace.layout().floating, []);
        assert!(
            workspace
                .layout()
                .root
                .as_ref()
                .is_some_and(|root| node_contains(root, Panel::Hierarchy))
        );
    }

    /// The workspace JSON of the old default: Hierarchy in the icon rail at the right edge.
    fn old_default() -> Workspace {
        let mut layout = default_layout();
        let Some(Node::Split { second, .. }) = layout.root.take() else {
            panic!("the default layout has a root split");
        };
        let Node::Split { first, second, .. } = *second else {
            panic!("the canvas and the right dock");
        };
        let Node::Dock { side, mut columns } = *second else {
            panic!("the right dock");
        };
        columns.push(Column {
            groups: vec![Group::new(vec![Panel::Hierarchy], 0)],
            width: 300.0,
            iconic: true,
            iconic_width: Some(38.0),
        });
        layout.root = Some(Node::Split {
            axis: SplitAxis::Horizontal,
            size: SplitSize::FixedSecond(338.0),
            first,
            second: Box::new(Node::Dock { side, columns }),
        });
        Workspace(CraftWorkspace::new(layout))
    }

    /// A left dock: the groups of its first column, its width and the size of its split.
    type StartDock = (Vec<Vec<Panel>>, f32, Option<SplitSize>);

    /// The left docks of `node`: the first column's groups and its width, and the size of the
    /// split that holds each.
    fn start_docks(node: &Node<Panel>, size: Option<SplitSize>, out: &mut Vec<StartDock>) {
        match node {
            Node::Split {
                size: s,
                first,
                second,
                ..
            } => {
                start_docks(first, Some(*s), out);
                start_docks(second, None, out);
            }
            Node::Dock {
                side: Side::Start,
                columns,
            } => out.push((
                columns[0].groups.iter().map(|g| g.panels.clone()).collect(),
                columns[0].width,
                size,
            )),
            _ => {}
        }
    }

    /// The groups of every iconic column in `v`, as text.
    fn iconic_panels(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if m.get("iconic") == Some(&serde_json::Value::Bool(true)) {
                    out.push(m["groups"].to_string());
                }
                m.values().for_each(|v| iconic_panels(v, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| iconic_panels(v, out)),
            _ => {}
        }
    }

    /// Loads `saved` and checks that Hierarchy is the first group of the one left dock at the
    /// default width, in the layout once and in no iconic column. Returns the groups of that
    /// column.
    fn loads_into_the_left_dock(saved: &str) -> (Workspace, Vec<Vec<Panel>>) {
        let loaded = Workspace::from_json(saved).expect("load");
        let root = loaded.layout().root.as_ref().expect("a root");
        let mut docks = Vec::new();
        start_docks(root, None, &mut docks);
        assert_eq!(docks.len(), 1, "one left dock: {docks:?}");
        let (groups, width, size) = docks.remove(0);
        assert_eq!(groups[0], [Panel::Hierarchy]);
        assert!(
            (width - HIERARCHY_WIDTH).abs() < f32::EPSILON,
            "width {width}"
        );
        assert_eq!(size, Some(SplitSize::FixedFirst(HIERARCHY_WIDTH)));
        let value = serde_json::to_value(loaded.layout()).expect("encode");
        let text = value.to_string();
        assert_eq!(text.matches("\"Hierarchy\"").count(), 1);
        let mut iconic = Vec::new();
        iconic_panels(&value, &mut iconic);
        assert!(
            iconic.iter().all(|g| !g.contains("Hierarchy")),
            "{iconic:?}"
        );
        (loaded, groups)
    }

    #[test]
    fn a_saved_workspace_with_the_hierarchy_in_the_icon_rail_gets_the_left_dock() {
        // The default of the builds before the left dock: Hierarchy alone in an iconic column.
        let (loaded, _) = loads_into_the_left_dock(&old_default().to_json().expect("save"));
        let text = serde_json::to_string(loaded.layout()).expect("encode");
        assert!(
            !text.contains("\"iconic\":true"),
            "the emptied rail column is removed"
        );
    }

    #[test]
    fn a_rail_column_with_more_groups_gives_up_only_the_hierarchy() {
        // As a workspace saved by an earlier build holds it: Path Inspector and Hierarchy are two
        // groups of one iconic column, the Hierarchy group with a flyout width.
        let saved = include_str!("testdata/rail-with-path-inspector.json");
        let (loaded, _) = loads_into_the_left_dock(saved);
        let Some(Node::Split { second, .. }) = &loaded.layout().root else {
            panic!("a root split");
        };
        let Node::Split { second, .. } = &**second else {
            panic!("the canvas and the right dock");
        };
        let Node::Dock { side, columns } = &**second else {
            panic!("the right dock");
        };
        assert_eq!(*side, Side::End);
        assert_eq!(columns.len(), 2);
        assert!(columns[1].iconic);
        assert_eq!(columns[1].groups.len(), 1);
        assert_eq!(columns[1].groups[0].panels, [Panel::PathInspector]);
    }

    /// Takes the Console out of every tab group of `node`.
    fn drop_console(node: &mut Node<Panel>) {
        match node {
            Node::Split { first, second, .. } => {
                drop_console(first);
                drop_console(second);
            }
            Node::Tabs { panels, active } => {
                panels.retain(|p| *p != Panel::Console);
                *active = (*active).min(panels.len().saturating_sub(1));
            }
            _ => {}
        }
    }

    #[test]
    fn a_left_dock_that_is_already_there_takes_the_hierarchy() {
        // A saved left dock (here 250 points wide, holding the Console) and Hierarchy in the rail.
        let old = old_default();
        let mut layout = old.layout().clone();
        let mut root = layout.root.take().expect("root");
        drop_console(&mut root);
        layout.root = Some(Node::Split {
            axis: SplitAxis::Horizontal,
            size: SplitSize::FixedFirst(250.0),
            first: Box::new(Node::Dock {
                side: Side::Start,
                columns: vec![Column::new(
                    vec![Group::new(vec![Panel::Console], 0)],
                    250.0,
                )],
            }),
            second: Box::new(root),
        });
        let saved = Workspace(CraftWorkspace::new(layout))
            .to_json()
            .expect("save");
        let (_, groups) = loads_into_the_left_dock(&saved);
        assert_eq!(groups, [vec![Panel::Hierarchy], vec![Panel::Console]]);
    }

    /// The default layout with the left dock and its column at `width`, saved and loaded.
    fn saved_left_dock_at(width: f32) -> Workspace {
        let mut layout = default_layout();
        let Some(Node::Split { size, first, .. }) = &mut layout.root else {
            panic!("a root split");
        };
        *size = SplitSize::FixedFirst(width);
        let Node::Dock { columns, .. } = &mut **first else {
            panic!("the left dock");
        };
        columns[0].width = width;
        let saved = Workspace(CraftWorkspace::new(layout))
            .to_json()
            .expect("save");
        Workspace::from_json(&saved).expect("load")
    }

    /// W2: a left dock that an earlier build saved at the old default of 400 points takes the new
    /// default width, its split and its column.
    #[test]
    fn a_left_dock_saved_at_the_old_default_takes_the_new_width() {
        let loaded = saved_left_dock_at(OLD_HIERARCHY_WIDTH);
        let mut docks = Vec::new();
        start_docks(
            loaded.layout().root.as_ref().expect("root"),
            None,
            &mut docks,
        );
        assert_eq!(docks.len(), 1);
        let (groups, width, size) = docks.remove(0);
        assert_eq!(groups[0], [Panel::Hierarchy]);
        assert!(
            (width - HIERARCHY_WIDTH).abs() < f32::EPSILON,
            "width {width}"
        );
        assert_eq!(size, Some(SplitSize::FixedFirst(HIERARCHY_WIDTH)));
        const { assert!(HIERARCHY_WIDTH > OLD_HIERARCHY_WIDTH) };
    }

    /// W2: a width the user set (narrower or wider than either default) is kept.
    #[test]
    fn a_left_dock_width_the_user_set_is_kept() {
        for w in [320.0, 430.0, 520.0] {
            let loaded = saved_left_dock_at(w);
            let mut docks = Vec::new();
            start_docks(
                loaded.layout().root.as_ref().expect("root"),
                None,
                &mut docks,
            );
            let (_, width, size) = docks.remove(0);
            assert!((width - w).abs() < f32::EPSILON, "{w}: width {width}");
            assert_eq!(size, Some(SplitSize::FixedFirst(w)), "{w}");
        }
    }

    #[test]
    fn a_rail_that_held_only_the_hierarchy_leaves_no_empty_dock() {
        let layout = Layout {
            root: Some(Node::Split {
                axis: SplitAxis::Horizontal,
                size: SplitSize::FixedSecond(38.0),
                first: Box::new(Node::Tabs {
                    panels: Panel::ALL
                        .into_iter()
                        .filter(|p| *p != Panel::Hierarchy)
                        .collect(),
                    active: 0,
                }),
                second: Box::new(Node::Dock {
                    side: Side::End,
                    columns: vec![Column {
                        groups: vec![Group::new(vec![Panel::Hierarchy], 0)],
                        width: 300.0,
                        iconic: true,
                        iconic_width: Some(38.0),
                    }],
                }),
            }),
            floating: Vec::new(),
        };
        let saved = Workspace(CraftWorkspace::new(layout))
            .to_json()
            .expect("save");
        let (loaded, _) = loads_into_the_left_dock(&saved);
        let text = serde_json::to_string(loaded.layout()).expect("encode");
        assert!(!text.contains("\"End\""), "{text}");
    }

    #[test]
    fn a_hierarchy_the_user_placed_elsewhere_stays_where_it_is() {
        let mut workspace = old_default();
        workspace
            .apply_actions([Action::Float {
                panel: Panel::Hierarchy,
                rect: [300.0, 150.0, 300.0, 400.0],
            }])
            .expect("float");
        let loaded = Workspace::from_json(&workspace.to_json().expect("save")).expect("load");
        assert_eq!(loaded.layout().floating.len(), 1);
        assert_eq!(
            loaded.layout().floating[0].rect,
            [300.0, 150.0, 300.0, 400.0]
        );
        // The default layout loads as it is saved: no second left dock is made.
        let default =
            Workspace::from_json(&Workspace::default().to_json().expect("save")).expect("load");
        assert_eq!(
            serde_json::to_value(default.layout()).expect("a"),
            serde_json::to_value(default_layout()).expect("b")
        );
    }

    #[test]
    fn panel_header_matches_source_menu_only_width() {
        assert_eq!(panel_group_header_width(Panel::Layers), 28.0);
        assert_eq!(panel_group_header_width(Panel::Canvas), 0.0);
    }

    #[test]
    fn document_tab_close_uses_platform_source_offset() {
        let tab = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(188.0, 34.0));
        assert_eq!(document_tab_positions(tab, true), (26.0, 42.0));
        assert_eq!(document_tab_positions(tab, false), (182.0, 24.0));
    }
}
