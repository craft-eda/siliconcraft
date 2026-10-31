//! Bounded source-cell witness through the actual native canvas input route.
use sc_view::{
    ObjectId, ObjectKind, ObjectRef, ViewKey, request::LayerKind, response::PropertyPage,
};
use serde_json::{Value, json};
#[cfg(test)]
#[path = "click_tests.rs"]
mod tests;

struct ClickInput {
    point: egui::Pos2,
    phase: u8,
    press_frame: Option<u64>,
    release_frame: Option<u64>,
}
impl ClickInput {
    fn new(point: egui::Pos2) -> Self {
        Self {
            point,
            phase: 0,
            press_frame: None,
            release_frame: None,
        }
    }
    fn input(&mut self, input: &mut egui::RawInput, frame: u64) {
        let pressed = match self.phase {
            0 => {
                self.press_frame = Some(frame);
                true
            }
            2 => {
                self.release_frame = Some(frame);
                false
            }
            _ => return,
        };
        input.events.push(egui::Event::PointerMoved(self.point));
        input.events.push(egui::Event::PointerButton {
            pos: self.point,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        self.phase += 1;
    }
    fn rendered_press(&mut self) {
        if self.phase == 1 {
            self.phase = 2;
        }
    }
    fn verify(&self) -> Result<(), String> {
        match (self.press_frame, self.release_frame) {
            (Some(press), Some(release)) if self.phase == 3 && release > press => Ok(()),
            _ => Err("Click witness requires a rendered primary press and a later release".into()),
        }
    }
}

pub struct ClickProbe {
    expected: PropertyPage,
    bounds: [i32; 4],
    die: [i32; 4],
    metadata: Value,
    local: bool,
    fitted: bool,
    key: Option<ViewKey>,
    initial_scope: Option<Value>,
    settled_scope: Option<Value>,
    canvas: Option<egui::Rect>,
    settled_frames: usize,
    click: Option<ClickInput>,
}
fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("Click witness failed: {message}"))
    }
}
fn scope(session: &sc_ui::Session) -> Result<Value, String> {
    let (view, request) = session
        .review_view()
        .ok_or("Click witness has no displayed authority")?;
    Ok(
        json!({"connection":view.connection,"lease":view.lease,"generation":view.generation,"key":view.key,"scene_request":request}),
    )
}
fn verify_selection(
    expected: ObjectRef,
    selected: &[ObjectRef],
    page_key: ViewKey,
    page: &PropertyPage,
) -> Result<(), String> {
    require(
        selected == [expected],
        "actual selected full ObjectRef differs from independent source instance",
    )?;
    require(
        page_key == expected.key && page.object == expected.object,
        "actual property scope or object differs from accepted click",
    )
}
impl ClickProbe {
    fn verify_completion(
        &self,
        expected: ObjectRef,
        selected: &[ObjectRef],
        page: Option<&sc_view::response::QueryResult<PropertyPage>>,
        full_bounds: Option<[i32; 4]>,
        scene: &sc_render::Scene,
    ) -> Result<bool, String> {
        self.verified_bounds(expected, scene, full_bounds)?;
        let Some(page) = page else {
            return Ok(false);
        };
        verify_selection(expected, selected, page.key, &page.data)?;
        if self.local {
            super::probe::verify_instance(&page.data, false)?;
        } else {
            super::source::verify_properties(&self.expected, &page.data)?;
        }
        require(
            page.next.is_none() && !page.truncated,
            "actual source property page is incomplete",
        )?;
        Ok(true)
    }
    fn verified_bounds(
        &self,
        expected: ObjectRef,
        scene: &sc_render::Scene,
        full_bounds: Option<[i32; 4]>,
    ) -> Result<[i32; 4], String> {
        require(
            scene.key() == expected.key,
            "selected source geometry has another view key",
        )?;
        if let Some(bounds) = full_bounds {
            require(
                bounds == self.bounds,
                "completed inspection bounds contradict independent source bounds",
            )?;
        }
        scene.records().iter().find(|record| record.layer == LayerKind::Instances
            && record.object == Some(expected.object) && record.coordinates == self.bounds
            && matches!(record.value,sc_view::tile::RecordValue::Rectangle))
            .map(|record|record.coordinates)
            .ok_or_else(||"Click witness failed: exact current instance body differs from independent full source bounds or is missing".into())
    }
    pub fn outline_check(
        &self,
        session: &sc_ui::Session,
        content: egui::Rect,
    ) -> Result<super::pixels::OutlineCheck, String> {
        let expected = ObjectRef {
            key: self.key.ok_or("Click source key unavailable")?,
            object: self.expected.object,
        };
        let bounds = self.verified_bounds(
            expected,
            session.scene.as_ref().ok_or("Click scene unavailable")?,
            session.inspection.full_bounds,
        )?;
        super::pixels::OutlineCheck::from_bounds(session, content, bounds)
    }
    pub fn failure_metadata(&self) -> Value {
        json!({"source":self.metadata,"expected":self.expected.object,"bounds":self.bounds,"initial_scope":self.initial_scope,"accepted_scope":self.settled_scope,"canvas":self.canvas,"input":self.click.as_ref().map(|c|json!({"phase":c.phase,"point":c.point,"press_frame":c.press_frame,"release_frame":c.release_frame}))})
    }
    pub fn new(expected: PropertyPage, bounds: [i32; 4], die: [i32; 4], metadata: Value) -> Self {
        Self {
            expected,
            bounds,
            die,
            metadata,
            local: false,
            fitted: false,
            key: None,
            initial_scope: None,
            settled_scope: None,
            canvas: None,
            settled_frames: 0,
            click: None,
        }
    }
    pub fn local(checkpoint: &std::path::Path, sha256: &str) -> Self {
        let mut probe = Self::new(
            PropertyPage {
                object: ObjectId {
                    kind: ObjectKind::Instance,
                    raw: 0,
                },
                properties: vec![],
                geometry: sc_view::response::ObjectGeometry::Available {
                    bounds: [460, 0, 1840, 2720],
                },
            },
            [460, 0, 1840, 2720],
            [0, 0, 29900, 10880],
            json!({"mode":"local-checkpoint","checkpoint":checkpoint,"sha256":sha256,"source":"maintained source20 b0"}),
        );
        probe.local = true;
        probe
    }
    pub fn input(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some(click) = &mut self.click {
            click.input(input, ctx.cumulative_frame_nr());
        }
    }
    #[allow(
        clippy::too_many_lines,
        clippy::float_cmp,
        reason = "one bounded actual-input sequence compares exactly representable integer source DBU"
    )]
    pub fn poll(
        &mut self,
        app: &mut sc_ui::Workstation,
        ctx: &egui::Context,
    ) -> Result<Option<Value>, String> {
        if let Some(error) = app.local_error() {
            return Err(error.to_owned());
        }
        let tool = app.review_tool();
        require(tool == "Select", "native toolbar tool is not Select")?;
        let Some(session) = app.local_for_review() else {
            return Ok(None);
        };
        if session.disconnected {
            return Err(session.status.clone());
        }
        if self.key.is_some() {
            require(
                session.inspection_available(),
                "displayed inspection authority expired or became stale",
            )?;
        }
        if !session.ready() {
            return Ok(None);
        }
        if let Some(error) = &session.inspection.error {
            return Err(error.clone());
        }
        let key = session
            .scene
            .as_ref()
            .ok_or("Click scene unavailable")?
            .key();
        if let Some(expected) = self.key {
            require(key == expected, "displayed source key changed")?;
        } else {
            self.key = Some(key);
            self.initial_scope = Some(scope(session)?);
        }
        let expected = ObjectRef {
            key,
            object: self.expected.object,
        };
        require(
            session.visibility.show(LayerKind::Pins)
                && session.visibility.port_pins
                && session.visibility.cell_pins,
            "default cell-body proof requires both pin categories visible",
        )?;
        if !self.fitted {
            require(
                session.inspection.selected.is_empty(),
                "initial selection must be empty",
            )?;
            let die = session.die.ok_or("Click source die unavailable")?;
            require(
                [die.x, die.y, die.x + die.width, die.y + die.height] == self.die.map(f64::from),
                "native die differs from independent source",
            )?;
            self.metadata["initial_scene"] = json!({"die":self.die,"scope":self.initial_scope,"records":session.scene.as_ref().map(|s|s.records().len()),"metadata":session.scene.as_ref().map(sc_render::Scene::metadata)});
            let [x, y, right, top] = self.bounds.map(f64::from);
            require(
                right > x && top > y,
                "source instance has no positive physical body",
            )?;
            session.fit_target = Some(sc_render::Rect {
                x,
                y,
                width: right - x,
                height: top - y,
            });
            session.fit_pending = true;
            self.fitted = true;
            return Ok(None);
        }
        if self.click.is_none() {
            require(
                session.inspection.selected.is_empty(),
                "selection changed before actual input",
            )?;
            if !session.review_view_settled() {
                self.settled_frames = 0;
                return Ok(None);
            }
            let current = scope(session)?;
            let canvas = session.canvas.ok_or("Click canvas unavailable")?;
            if self.settled_scope.as_ref() != Some(&current) || self.canvas != Some(canvas) {
                self.settled_frames = 0;
                self.settled_scope = Some(current);
                self.canvas = Some(canvas);
            }
            self.settled_frames += 1;
            if self.settled_frames < 3 {
                return Ok(None);
            }
            let scene = session.scene.as_ref().ok_or("Click scene unavailable")?;
            require(
                scene.records().iter().any(|r| {
                    r.layer == LayerKind::Instances
                        && r.object == Some(expected.object)
                        && r.coordinates == self.bounds
                }),
                "settled tile omits the independently supplied full instance body",
            )?;
            let [x, y, right, top] = self.bounds.map(f64::from);
            let mut chosen = None;
            for iy in 1..=5 {
                for ix in 1..=5 {
                    let point = session.viewport.world_to_screen([
                        x + (right - x) * f64::from(ix) / 6.0,
                        y + (top - y) * f64::from(iy) / 6.0,
                    ]);
                    let world = session.viewport.screen_to_world(point);
                    let winner = session
                        .inspection
                        .overlay()
                        .and_then(|o| {
                            o.pick(world, 4.0 / session.viewport.scale(), &session.visibility)
                        })
                        .or_else(|| {
                            scene.pick(world, 4.0 / session.viewport.scale(), &session.visibility)
                        });
                    if canvas.contains(point)
                        && session.canvas_layer.is_some()
                        && ctx.layer_id_at(point) == session.canvas_layer
                        && winner == Some(expected)
                    {
                        chosen = Some(point);
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
            self.click = Some(ClickInput::new(chosen.ok_or("Click fixture has no unoccluded default cell-body point in the bounded 5 by 5 candidates; pins remain visible")?));
            return Ok(None);
        }
        require(
            session.review_view_settled()
                && self.settled_scope.as_ref() == Some(&scope(session)?)
                && session.canvas == self.canvas,
            "accepted click viewport or display authority changed",
        )?;
        let click = self.click.as_mut().ok_or("Click input unavailable")?;
        if click.phase == 1 {
            require(
                session.inspection.selected.is_empty(),
                "press selected before the actual release",
            )?;
            click.rendered_press();
            return Ok(None);
        }
        if click.phase != 3 {
            return Ok(None);
        }
        click.verify()?;
        let click = self.click.as_ref().ok_or("Click input unavailable")?;
        require(
            session.inspection.selected == [expected],
            "actual canvas release did not select the independent source instance",
        )?;
        if !self.verify_completion(
            expected,
            &session.inspection.selected,
            session.inspection.properties.as_deref(),
            session.inspection.full_bounds,
            session.scene.as_ref().ok_or("Click scene unavailable")?,
        )? {
            return Ok(None);
        }
        let page = session
            .inspection
            .properties
            .as_ref()
            .ok_or("Click properties unavailable")?;
        let mut metadata = self.metadata.clone();
        metadata["click"] = json!({"point_screen":click.point,"point_world_dbu":session.viewport.screen_to_world(click.point),"press_frame":click.press_frame,"release_frame":click.release_frame,"tool":tool,"pins":{"master":true,"port_pins":true,"cell_pins":true},"expected":expected,"selected":session.inspection.selected,"properties":&**page,"bounds":self.bounds,"bounds_source":"exact current Instance record compared with independent full source bounds","inspection_full_bounds":session.inspection.full_bounds,"initial_scope":self.initial_scope,"accepted_scope":self.settled_scope,"final_scope":scope(session)?,"route":"raw_input_hook primary press/render/release/canvas","candidate_limit":25});
        Ok(Some(metadata))
    }
}
