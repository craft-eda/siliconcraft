//! Presentation styles, fill patterns and the viewport of the workstation.
mod fill_pattern;
mod style;
mod viewport;
pub use fill_pattern::paint_geometry;
pub use style::{FillPattern, GeometryStyle, ObjectRole, RenderStyle, install_style, style_for};
pub use viewport::{Rect, Viewport};
