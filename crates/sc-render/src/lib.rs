//! Presentation styles, fill patterns and the viewport of the workstation.
mod fill_pattern;
mod pattern_math;
mod style;
mod viewport;
pub use fill_pattern::paint_geometry;
pub use pattern_math::{PHASE_PERIOD, pattern_coverage, pattern_coverage_tier};
pub use style::{
    FillPattern, GeometryStyle, ObjectRole, ROLES, RenderStyle, install_style, style_for,
};
pub use viewport::{Rect, Viewport};
