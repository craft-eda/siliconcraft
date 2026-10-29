//! Explicit sample geometry and charged snapshot scenes with native canvas rendering.
mod canvas;
mod fixture;
#[cfg(unix)]
mod scene;
mod viewport;
#[cfg(unix)]
pub use scene::{RecordError, Scene, SceneError, SceneVisibility};
#[cfg(unix)]
mod scene_canvas;
#[cfg(unix)]
pub use scene_canvas::{SceneResponse, draw_scene};

pub use canvas::{
    CanvasResponse, CanvasTool, LayerVisibility, draw_canvas, draw_canvas_selection,
    draw_canvas_with_tool,
};
pub use fixture::{Fixture, Object, ObjectId, ObjectKind, Rect};
pub use viewport::Viewport;

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
mod scene_tests;
