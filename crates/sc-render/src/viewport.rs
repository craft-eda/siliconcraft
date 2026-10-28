use crate::Rect;

/// Affine world-to-screen transform with uniform scale.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    scale: f64,
    origin: [f64; 2],
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            scale: 1.0,
            origin: [0.0, 0.0],
        }
    }
}

impl Viewport {
    /// Fit the world rectangle in the screen rectangle with a 24 point margin.
    pub fn fit(&mut self, world: Rect, screen: egui::Rect) {
        if !world.width.is_finite()
            || !world.height.is_finite()
            || world.width <= 0.0
            || world.height <= 0.0
        {
            return;
        }
        let width = (f64::from(screen.width()) - 48.0).max(1.0);
        let height = (f64::from(screen.height()) - 48.0).max(1.0);
        self.scale = (width / world.width)
            .min(height / world.height)
            .clamp(0.02, 4096.0);
        self.origin = [
            f64::from(screen.center().x) - (world.x + world.width / 2.0) * self.scale,
            f64::from(screen.center().y) - (world.y + world.height / 2.0) * self.scale,
        ];
    }

    pub fn pan(&mut self, delta: egui::Vec2) {
        self.origin[0] += f64::from(delta.x);
        self.origin[1] += f64::from(delta.y);
    }

    /// Zoom about a screen point. Invalid factors have no effect.
    pub fn zoom_at(&mut self, factor: f64, pointer: egui::Pos2) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let before = self.screen_to_world(pointer);
        self.scale = (self.scale * factor).clamp(0.02, 4096.0);
        self.origin = [
            f64::from(pointer.x) - before[0] * self.scale,
            f64::from(pointer.y) - before[1] * self.scale,
        ];
    }

    #[must_use]
    #[allow(clippy::cast_possible_truncation)] // egui screen coordinates are f32.
    pub fn world_to_screen(&self, world: [f64; 2]) -> egui::Pos2 {
        egui::pos2(
            (world[0] * self.scale + self.origin[0]) as f32,
            (world[1] * self.scale + self.origin[1]) as f32,
        )
    }

    #[must_use]
    pub fn screen_to_world(&self, screen: egui::Pos2) -> [f64; 2] {
        [
            (f64::from(screen.x) - self.origin[0]) / self.scale,
            (f64::from(screen.y) - self.origin[1]) / self.scale,
        ]
    }

    #[must_use]
    pub const fn scale(&self) -> f64 {
        self.scale
    }
}
