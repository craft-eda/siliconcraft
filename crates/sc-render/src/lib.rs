//! Explicit sample geometry and charged snapshot scenes with native canvas rendering.
mod canvas;
mod fill_pattern;
mod fixture;
#[cfg(unix)]
mod scene;
mod style;
mod viewport;
pub use fill_pattern::paint_geometry;
#[cfg(unix)]
pub use scene::{RecordError, Scene, SceneError, SceneOwnerId, SceneRestore, SceneVisibility};
pub use style::{FillPattern, GeometryStyle, ObjectRole, RenderStyle, install_style, style_for};
#[cfg(unix)]
mod inspection_overlay;
#[cfg(unix)]
mod scene_canvas;
#[cfg(unix)]
mod scene_cover;
#[cfg(unix)]
pub use inspection_overlay::InspectionOverlay;
#[cfg(unix)]
pub use scene_canvas::{
    SceneResponse, draw_scene, draw_scene_cover, draw_scene_cover_with_overlay,
    draw_scene_with_overlay,
};
#[cfg(unix)]
pub use scene_cover::{CoverRegion, SceneCover, SceneCoverParts};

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
