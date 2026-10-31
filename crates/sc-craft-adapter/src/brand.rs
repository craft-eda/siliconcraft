//! Canonical application identity, separate from recolourable interface glyphs.

/// Platform-specific pre-rendered application icon. No runtime SVG parsing.
#[cfg(target_os = "macos")]
pub const APP_ICON_PNG: &[u8] =
    include_bytes!("../../../assets/app-icon/siliconcraft-macos-512.png");

/// Platform-specific pre-rendered application icon. No runtime SVG parsing.
#[cfg(not(target_os = "macos"))]
pub const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icon/siliconcraft-256.png");
