//! Illustrative fixture geometry and native canvas rendering.
mod canvas;
mod fixture;
mod viewport;

pub use canvas::{
    CanvasResponse, CanvasTool, LayerVisibility, draw_canvas, draw_canvas_selection,
    draw_canvas_with_tool,
};
pub use fixture::{Fixture, Object, ObjectId, ObjectKind, Rect};
pub use viewport::Viewport;

#[cfg(test)]
mod tests;
