#[path = "timing.rs"]
pub mod timing;

use sc_render::{Fixture, LayerVisibility, ObjectId, Viewport};

#[allow(clippy::struct_excessive_bools)] // Independent local view and interaction flags.
pub struct Model {
    pub sample: bool,
    pub tool: crate::app::Tool,
    pub selected_many: Vec<ObjectId>,
    pub scenario: String,
    pub timing: timing::TimingPath,
    pub endpoints: Vec<timing::Endpoint>,
    pub selected_endpoint: Option<usize>,
    pub report_row: Option<usize>,
    pub detail_available: bool,
    pub path_filter: String,
    pub hierarchy_filter: String,
    pub show_nets: bool,
    pub histogram_selection: Option<usize>,
    pub histogram_counts: bool,
    pub histogram_log: bool,
    pub histogram_filter: Option<usize>,
    pub histogram_drilldown: bool,
    pub fixture: Fixture,
    pub selected: Option<ObjectId>,
    pub viewport: Viewport,
    pub layers: LayerVisibility,
    pub fit_pending: bool,
    pub last_canvas: Option<egui::Rect>,
    pub canvas_interacted: bool,
    pub canvas_occlusion_width: f32,
    pub fit_target: Option<sc_render::Rect>,
    pub pointer: Option<[f64; 2]>,
    pub history: Vec<String>,
    pub console: String,
    pub output: Vec<String>,
}

impl Default for Model {
    fn default() -> Self {
        Self::build(false)
    }
}

impl Model {
    pub fn sample() -> Self {
        Self::build(true)
    }
    fn build(sample: bool) -> Self {
        Self {
            sample,
            tool: crate::app::Tool::Select,
            selected_many: if sample { vec![ObjectId(22)] } else { vec![] },
            scenario: if sample { "func_ss" } else { "" }.into(),
            timing: if sample {
                timing::path(timing::Check::Setup)
            } else {
                timing::TimingPath {
                    check: timing::Check::Setup,
                    scenario: "",
                    startpoint: "",
                    endpoint: "",
                    period_ps: 0,
                    rows: vec![],
                    arrival_ps: 0,
                    required_ps: 0,
                    slack_ps: 0,
                }
            },
            endpoints: if sample { timing::endpoints() } else { vec![] },
            selected_endpoint: sample.then_some(0),
            report_row: sample.then_some(16),
            detail_available: sample,
            path_filter: String::new(),
            hierarchy_filter: String::new(),
            show_nets: true,
            histogram_selection: sample.then_some(0),
            histogram_counts: false,
            histogram_log: false,
            histogram_filter: None,
            histogram_drilldown: false,
            fixture: if sample {
                Fixture::sample()
            } else {
                Fixture::empty()
            },
            selected: sample.then_some(ObjectId(22)),
            viewport: Viewport::default(),
            layers: LayerVisibility::default(),
            fit_pending: sample,
            last_canvas: None,
            canvas_interacted: false,
            canvas_occlusion_width: 0.0,
            fit_target: None,
            pointer: None,
            history: if sample {
                vec!["Opened local placement fixture".into()]
            } else {
                vec![]
            },
            console: String::new(),
            output: if sample {
                vec![
                    "Local fixture commands: help, select <id>, clear, fit. No engine attached."
                        .into(),
                ]
            } else {
                vec![]
            },
        }
    }
}

impl Model {
    pub fn select(&mut self, id: Option<ObjectId>) -> Result<(), String> {
        if let Some(id) = id {
            let object = self
                .fixture
                .object(id)
                .ok_or_else(|| format!("Unknown fixture object {}", id.0))?;
            self.history.push(format!("Selected {}", object.name));
        }
        self.selected_many = id.into_iter().collect();
        self.sync_object_selection();
        self.trim_logs();
        Ok(())
    }
    pub fn select_many(&mut self, mut ids: Vec<ObjectId>) -> Result<(), String> {
        for id in &ids {
            if self.fixture.object(*id).is_none() {
                return Err(format!("Unknown fixture object {}", id.0));
            }
        }
        ids.sort_by_key(|id| id.0);
        ids.dedup();
        self.selected_many = ids;
        self.sync_object_selection();
        self.history.push(format!(
            "Selected {} fixture objects",
            self.selected_many.len()
        ));
        self.trim_logs();
        Ok(())
    }
    fn sync_object_selection(&mut self) {
        self.selected = self.selected_many.first().copied();
        self.report_row = self.selected.and_then(|id| {
            self.timing.rows.iter().position(|row| {
                row.group == timing::Group::Data && self.timing_object(row.point) == Some(id)
            })
        });
        let mapped = self.selected_many.iter().any(|id| {
            self.timing
                .rows
                .iter()
                .any(|row| self.timing_object(row.point) == Some(*id))
        });
        self.detail_available = mapped;
        self.selected_endpoint =
            (mapped && self.timing.check == timing::Check::Setup && self.scenario == "func_ss")
                .then_some(0);
        self.layers.timing_path = mapped && self.path_is_mapped();
        self.histogram_selection = self.selected_endpoint.map(|_| 0);
        self.histogram_filter = None;
        self.histogram_drilldown = false;
    }
    pub fn timing_object(&self, point: &str) -> Option<ObjectId> {
        let name = point.rsplit_once('/').map_or(point, |(parent, _)| parent);
        self.fixture
            .objects()
            .iter()
            .find(|object| format!("{}/{}", object.parent, object.name) == name)
            .map(|object| object.id)
    }
    pub fn probe_row(&mut self, index: usize) {
        if let Some(row) = self.timing.rows.get(index) {
            let id = self.timing_object(row.point);
            self.selected = id;
            self.selected_many = id.into_iter().collect();
            self.report_row = Some(index);
            self.detail_available = true;
            self.selected_endpoint = (self.timing.check == timing::Check::Setup
                && self.scenario == "func_ss")
                .then_some(0);
            self.layers.timing_path = self.path_is_mapped();
            self.output.push(format!("Timing probe: {}", row.point));
            self.trim_logs();
        }
    }
    pub fn select_endpoint(&mut self, index: usize) {
        if index >= self.endpoints.len() {
            return;
        }
        self.selected_endpoint = Some(index);
        self.detail_available =
            index == 0 && self.timing.check == timing::Check::Setup && self.scenario == "func_ss";
        self.report_row = None;
        self.layers.timing_path = self.detail_available;
        let id = if self.detail_available {
            self.timing_object(self.timing.endpoint)
        } else {
            None
        };
        self.selected = id;
        self.selected_many = id.into_iter().collect();
        self.histogram_selection = Some(timing::bin_index(self.endpoints[index].slack_fs));
    }
    pub fn select_bin(&mut self, index: usize) {
        if index >= 23 {
            return;
        }
        self.histogram_selection = Some(index);
        self.histogram_filter = Some(index);
        self.histogram_drilldown = true;
        self.selected_endpoint = None;
        self.selected = None;
        self.selected_many.clear();
        self.report_row = None;
        self.detail_available = false;
        self.layers.timing_path = false;
    }
    pub fn choose_fixture(&mut self, check: timing::Check) {
        self.timing = timing::path(check);
        self.scenario = self.timing.scenario.into();
        self.detail_available = true;
        self.report_row = None;
        self.selected_endpoint = None;
        self.selected = None;
        self.selected_many.clear();
        self.layers.timing_path = false;
        self.histogram_selection = None;
        self.histogram_filter = None;
        self.histogram_drilldown = false;
        self.fit_target = None;
        self.fit_pending = false;
    }
    pub fn path_is_mapped(&self) -> bool {
        self.timing
            .rows
            .iter()
            .filter(|r| r.group == timing::Group::Data && r.kind == timing::Kind::Pin)
            .all(|r| self.timing_object(r.point).is_some())
    }
    pub fn apply_fit(&mut self, screen: egui::Rect) {
        let target = self.fit_target.take().unwrap_or(self.fixture.bounds());
        let screen = if self.canvas_occlusion_width > 0.0 {
            egui::Rect::from_min_max(
                screen.min,
                egui::pos2(
                    (screen.right() - self.canvas_occlusion_width).max(screen.left() + 80.0),
                    screen.bottom(),
                ),
            )
        } else {
            screen
        };
        self.viewport.fit(target, screen);
        self.fit_pending = false;
    }
    pub fn fit_path(&mut self) {
        if !self.path_is_mapped() {
            return;
        }
        let objects: Vec<_> = self
            .timing
            .rows
            .iter()
            .filter_map(|r| self.timing_object(r.point))
            .filter_map(|id| self.fixture.object(id))
            .collect();
        if objects.is_empty() {
            return;
        }
        let x = objects
            .iter()
            .map(|o| o.bounds.x)
            .fold(f64::INFINITY, f64::min);
        let y = objects
            .iter()
            .map(|o| o.bounds.y)
            .fold(f64::INFINITY, f64::min);
        let right = objects
            .iter()
            .map(|o| o.bounds.x + o.bounds.width)
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = objects
            .iter()
            .map(|o| o.bounds.y + o.bounds.height)
            .fold(f64::NEG_INFINITY, f64::max);
        self.fit_target = Some(sc_render::Rect {
            x: x - 20.0,
            y: y - 20.0,
            width: right - x + 40.0,
            height: bottom - y + 40.0,
        });
        self.fit_pending = true;
    }
    pub fn fit_row(&mut self, index: usize) {
        let Some(object) = self
            .timing
            .rows
            .get(index)
            .and_then(|r| self.timing_object(r.point))
            .and_then(|id| self.fixture.object(id))
        else {
            return;
        };
        self.fit_target = Some(sc_render::Rect {
            x: object.bounds.x - 20.0,
            y: object.bounds.y - 20.0,
            width: object.bounds.width + 40.0,
            height: object.bounds.height + 40.0,
        });
        self.fit_pending = true;
    }
    pub fn command(&mut self, input: &str) -> Result<(), String> {
        let words: Vec<_> = input.split_whitespace().collect();
        match words.as_slice() {
            ["help"] => self
                .output
                .push("help | select <object id> | clear | fit".into()),
            ["clear"] => self.select(None)?,
            ["fit"] => self.fit_pending = true,
            ["select", id] => self.select(Some(ObjectId(
                id.parse()
                    .map_err(|_| "Object id must be an unsigned integer")?,
            )))?,
            _ => return Err("Unknown local command. Enter help.".into()),
        }
        self.trim_logs();
        Ok(())
    }

    fn trim_logs(&mut self) {
        if self.history.len() > 1000 {
            self.history.drain(..self.history.len() - 1000);
        }
        if self.output.len() > 1000 {
            self.output.drain(..self.output.len() - 1000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_is_empty_and_sample_requires_an_explicit_choice() {
        let empty = Model::default();
        assert!(!empty.sample);
        assert_eq!(empty.selected_many, []);
        assert!(empty.endpoints.is_empty());
        assert!(!empty.detail_available);
        assert_eq!(empty.scenario, "");
        assert_eq!(empty.fixture.objects().len(), 0);
        assert_eq!(empty.fixture.background_cells().len(), 0);
        let sample = Model::sample();
        assert!(sample.sample);
        assert_eq!(sample.selected, Some(ObjectId(22)));
        assert!(!sample.endpoints.is_empty());
    }
    #[test]
    fn selection_resolves_one_object_for_every_panel() -> Result<(), String> {
        let mut model = Model::sample();
        model.command("select 3")?;
        assert_eq!(model.selected, Some(ObjectId(3)));
        let object = model.fixture.object(ObjectId(3)).ok_or("Missing fixture")?;
        assert!(
            model
                .history
                .last()
                .is_some_and(|entry| entry.ends_with(&object.name))
        );
        assert!(
            model
                .command("select 99999")
                .is_err_and(|error| error == "Unknown fixture object 99999")
        );
        assert_eq!(model.selected, Some(ObjectId(3)));
        model.command("clear")?;
        assert_eq!(model.selected, None);
        Ok(())
    }
    #[test]
    fn engine_like_commands_are_not_simulated() {
        let mut model = Model::sample();
        assert_eq!(
            model.command("place.run"),
            Err("Unknown local command. Enter help.".into())
        );
        assert_eq!(
            model.command("select invalid"),
            Err("Object id must be an unsigned integer".into())
        );
        assert_eq!(model.selected, Some(ObjectId(22)));
    }
    #[test]
    fn unsupported_and_geometry_selection_clear_stale_path_state() -> Result<(), String> {
        let mut model = Model::sample();
        assert_eq!(model.selected_many, vec![ObjectId(22)]);
        model.select_endpoint(1);
        assert_eq!(model.selected_endpoint, Some(1));
        assert_eq!(model.selected_many, [] as [sc_render::ObjectId; 0]);
        assert!(!model.detail_available);
        assert!(!model.layers.timing_path);
        model.select(Some(ObjectId(0)))?;
        assert!(model.selected_endpoint.is_none());
        assert!(!model.detail_available);
        assert!(!model.layers.timing_path);
        model.select_many(vec![ObjectId(19), ObjectId(0), ObjectId(19)])?;
        assert_eq!(model.selected_many, vec![ObjectId(0), ObjectId(19)]);
        assert_eq!(model.selected, Some(ObjectId(0)));
        assert_eq!(model.selected_endpoint, Some(0));
        assert!(model.layers.timing_path);
        model.select(None)?;
        assert_eq!(model.selected_many, [] as [sc_render::ObjectId; 0]);
        assert!(model.selected_endpoint.is_none());
        assert!(!model.detail_available);
        assert!(!model.layers.timing_path);
        Ok(())
    }
    #[test]
    fn histogram_interval_does_not_silently_select_an_endpoint() {
        let mut model = Model::sample();
        model.select_bin(0);
        assert_eq!(model.histogram_filter, Some(0));
        assert!(model.histogram_drilldown);
        assert_eq!(model.selected_endpoint, None);
        assert!(!model.layers.timing_path);
        model.select_endpoint(0);
        assert_eq!(model.selected, Some(ObjectId(22)));
        assert_eq!(model.histogram_selection, Some(0));
        model.select_endpoint(100);
        assert_eq!(model.histogram_selection, Some(6));
        assert!(!model.detail_available);
        assert!(!model.layers.timing_path);
    }
    #[test]
    fn hold_preserves_real_report_and_disables_unmapped_canvas_path() {
        let mut model = Model::sample();
        model.choose_fixture(timing::Check::Hold);
        assert_eq!(model.timing.slack_ps, 287);
        assert_eq!(model.scenario, "func_ff");
        assert!(model.detail_available);
        assert_eq!(model.selected_endpoint, None);
        assert_eq!(model.selected_many, [] as [sc_render::ObjectId; 0]);
        assert!(!model.layers.timing_path);
        assert!(!model.path_is_mapped());
        model.fit_path();
        assert!(model.fit_target.is_none());
    }
    #[test]
    fn explicit_path_fit_keeps_all_mapped_cells_before_the_flyout() {
        let mut model = Model {
            canvas_occlusion_width: 640.0,
            ..Model::sample()
        };
        model.fit_path();
        assert!(model.fit_target.is_some());
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 700.0));
        model.apply_fit(screen);
        for id in 16..=22 {
            let object = model
                .fixture
                .object(ObjectId(id))
                .expect("Mapped fixture cell");
            let point = model
                .viewport
                .world_to_screen([object.bounds.x, object.bounds.y]);
            assert!(
                point.x >= 24.0 && point.x <= 536.0,
                "Cell {id} obscured at {point:?}"
            );
        }
        assert!(!model.fit_pending);
    }
}
