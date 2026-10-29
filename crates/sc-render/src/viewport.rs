use crate::Rect;

/// Affine world-to-screen transform with uniform scale.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    scale: f64,
    world_anchor: [f64; 2],
    screen_anchor: [f64; 2],
    positive_y_up: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            scale: 1.0,
            world_anchor: [0.0; 2],
            screen_anchor: [0.0; 2],
            positive_y_up: false,
        }
    }
}

impl Viewport {
    /// Fit physical scene geometry, including a line envelope with one zero extent.
    /// Empty scenes, point-only envelopes and invalid inputs leave the transform unchanged.
    #[cfg(unix)]
    pub fn fit_scene(&mut self, scene: &crate::Scene, screen: egui::Rect) {
        if let Some(bounds) = scene.bounds()
            && self.fit_bounds(bounds, screen, true)
        {
            self.use_physical_coordinates();
        }
    }

    /// Physical world coordinates in source DBU, with positive Y up.
    #[must_use]
    pub fn physical() -> Self {
        Self {
            positive_y_up: true,
            ..Self::default()
        }
    }

    /// Keep anchors fixed and select physical axes.
    pub fn use_physical_coordinates(&mut self) {
        self.positive_y_up = true;
    }

    fn y_direction(&self) -> f64 {
        if self.positive_y_up { -1.0 } else { 1.0 }
    }

    /// Fit the world rectangle in the screen rectangle with a 24 point margin.
    pub fn fit(&mut self, world: Rect, screen: egui::Rect) {
        self.fit_bounds(world, screen, false);
    }

    fn fit_bounds(&mut self, world: Rect, screen: egui::Rect, allow_line: bool) -> bool {
        if !world.x.is_finite()
            || !world.y.is_finite()
            || !world.width.is_finite()
            || !world.height.is_finite()
            || world.width < 0.0
            || world.height < 0.0
            || if allow_line {
                world.width == 0.0 && world.height == 0.0
            } else {
                world.width == 0.0 || world.height == 0.0
            }
            || !screen.is_finite()
            || screen.width() <= 0.0
            || screen.height() <= 0.0
        {
            return false;
        }
        let center = [world.x + world.width / 2.0, world.y + world.height / 2.0];
        if !center.iter().all(|v| v.is_finite()) {
            return false;
        }
        let width = (f64::from(screen.width()) - 48.0).max(1.0);
        let height = (f64::from(screen.height()) - 48.0).max(1.0);
        // A zero extent does not constrain scale. The other axis is strictly positive.
        let x_scale = if world.width > 0.0 {
            width / world.width
        } else {
            f64::INFINITY
        };
        let y_scale = if world.height > 0.0 {
            height / world.height
        } else {
            f64::INFINITY
        };
        self.scale = x_scale.min(y_scale).clamp(1.0e-12, 4096.0);
        self.world_anchor = center;
        self.screen_anchor = [f64::from(screen.center().x), f64::from(screen.center().y)];
        true
    }

    pub fn pan(&mut self, delta: egui::Vec2) {
        let next = [
            self.screen_anchor[0] + f64::from(delta.x),
            self.screen_anchor[1] + f64::from(delta.y),
        ];
        if next.iter().all(|v| v.is_finite()) {
            self.screen_anchor = next;
        }
    }

    /// Zoom about a screen point. Invalid factors have no effect.
    pub fn zoom_at(&mut self, factor: f64, pointer: egui::Pos2) {
        if !factor.is_finite() || factor <= 0.0 || !pointer.is_finite() {
            return;
        }
        let before = self.screen_to_world(pointer);
        self.scale = (self.scale * factor).clamp(1.0e-12, 4096.0);
        self.world_anchor = before;
        self.screen_anchor = [f64::from(pointer.x), f64::from(pointer.y)];
    }

    #[must_use]
    #[allow(clippy::cast_possible_truncation)] // egui screen coordinates are f32.
    pub fn world_to_screen(&self, world: [f64; 2]) -> egui::Pos2 {
        egui::pos2(
            ((world[0] - self.world_anchor[0]) * self.scale + self.screen_anchor[0]) as f32,
            ((world[1] - self.world_anchor[1]) * self.scale * self.y_direction()
                + self.screen_anchor[1]) as f32,
        )
    }

    #[must_use]
    pub fn screen_to_world(&self, screen: egui::Pos2) -> [f64; 2] {
        [
            self.world_anchor[0] + (f64::from(screen.x) - self.screen_anchor[0]) / self.scale,
            self.world_anchor[1]
                + (f64::from(screen.y) - self.screen_anchor[1]) / self.scale * self.y_direction(),
        ]
    }

    #[must_use]
    pub const fn scale(&self) -> f64 {
        self.scale
    }

    /// World envelope of the screen rectangle under the active axis convention.
    #[must_use]
    pub fn visible_bounds(&self, screen: egui::Rect) -> Rect {
        let a = self.screen_to_world(screen.min);
        let b = self.screen_to_world(screen.max);
        Rect {
            x: a[0].min(b[0]),
            y: a[1].min(b[1]),
            width: (b[0] - a[0]).abs(),
            height: (b[1] - a[1]).abs(),
        }
    }
}
