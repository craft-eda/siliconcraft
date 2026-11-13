//! Embedded `VectorCraft` icon assets prepared by craft-ui's shared SVG catalog.

use std::sync::OnceLock;

use craft_ui::icons::{SvgIconSet, SvgStyle};
use egui::{Color32, ImageSource, Rect, Ui};

const ICONS: &[(&str, &[u8])] = &[
    (
        "dc-selection",
        include_bytes!("../assets/icons/dc-selection.svg"),
    ),
    (
        "dc-arrow-fill",
        include_bytes!("../assets/icons/dc-arrow-fill.svg"),
    ),
    ("hand", include_bytes!("../assets/icons/hand.svg")),
    ("ruler", include_bytes!("../assets/icons/ruler.svg")),
    ("zoom-in", include_bytes!("../assets/icons/zoom-in.svg")),
    ("layers", include_bytes!("../assets/icons/layers.svg")),
    ("house", include_bytes!("../assets/icons/house.svg")),
    (
        "chevron-down",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        "chevrons-left",
        include_bytes!("../assets/icons/chevrons-left.svg"),
    ),
    (
        "chevrons-right",
        include_bytes!("../assets/icons/chevrons-right.svg"),
    ),
    ("frame", include_bytes!("../assets/icons/frame.svg")),
    (
        "chart-column",
        include_bytes!("../assets/icons/chart-column.svg"),
    ),
    ("history", include_bytes!("../assets/icons/history.svg")),
    (
        "chart-no-axes-column",
        include_bytes!("../assets/icons/chart-no-axes-column.svg"),
    ),
    ("route", include_bytes!("../assets/icons/route.svg")),
    ("clock", include_bytes!("../assets/icons/clock.svg")),
    ("settings", include_bytes!("../assets/icons/settings.svg")),
    ("info", include_bytes!("../assets/icons/info.svg")),
    ("map", include_bytes!("../assets/icons/map.svg")),
    (
        "square-dashed",
        include_bytes!("../assets/icons/square-dashed.svg"),
    ),
    (
        "dc-list-view",
        include_bytes!("../assets/icons/dc-list-view.svg"),
    ),
    (
        "dc-transform-panel",
        include_bytes!("../assets/icons/dc-transform-panel.svg"),
    ),
    ("x", include_bytes!("../assets/icons/x.svg")),
    ("move", include_bytes!("../assets/icons/move.svg")),
    (
        "eda-hierarchy",
        include_bytes!("../assets/icons/eda-hierarchy.svg"),
    ),
    (
        "eda-timing-path",
        include_bytes!("../assets/icons/eda-timing-path.svg"),
    ),
    (
        "eda-flyline",
        include_bytes!("../assets/icons/eda-flyline.svg"),
    ),
    ("eda-cell", include_bytes!("../assets/icons/eda-cell.svg")),
    ("menu", include_bytes!("../assets/icons/menu.svg")),
    (
        "maximize-2",
        include_bytes!("../assets/icons/maximize-2.svg"),
    ),
    ("minus", include_bytes!("../assets/icons/minus.svg")),
    (
        "chevron-left",
        include_bytes!("../assets/icons/chevron-left.svg"),
    ),
    (
        "chevron-right",
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (
        "mouse-pointer",
        include_bytes!("../assets/icons/mouse-pointer.svg"),
    ),
    ("eye", include_bytes!("../assets/icons/eye.svg")),
    ("eye-off", include_bytes!("../assets/icons/eye-off.svg")),
    ("eye-mixed", include_bytes!("../assets/icons/eye-mixed.svg")),
    ("pointer", include_bytes!("../assets/icons/pointer.svg")),
    (
        "pointer-off",
        include_bytes!("../assets/icons/pointer-off.svg"),
    ),
    (
        "pointer-mixed",
        include_bytes!("../assets/icons/pointer-mixed.svg"),
    ),
    ("bookmark", include_bytes!("../assets/icons/bookmark.svg")),
    ("plus", include_bytes!("../assets/icons/plus.svg")),
    ("copy", include_bytes!("../assets/icons/copy.svg")),
    ("rotate-cw", include_bytes!("../assets/icons/rotate-cw.svg")),
    ("play", include_bytes!("../assets/icons/play.svg")),
    ("maximize", include_bytes!("../assets/icons/maximize.svg")),
    ("locate", include_bytes!("../assets/icons/locate.svg")),
    ("funnel", include_bytes!("../assets/icons/funnel.svg")),
    (
        "octagon-alert",
        include_bytes!("../assets/icons/octagon-alert.svg"),
    ),
];

fn catalog() -> &'static SvgIconSet {
    static ICONS_CATALOG: OnceLock<SvgIconSet> = OnceLock::new();
    ICONS_CATALOG.get_or_init(|| {
        SvgIconSet::new(
            ICONS,
            SvgStyle {
                current_color: "white",
                stroke_width: Some("1.6"),
            },
            "bytes://siliconcraft/icons/",
            "square-dashed",
        )
    })
}

pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
}

/// Whether the set has an icon of this name.
#[cfg(test)]
#[must_use]
pub(crate) fn exists(name: &str) -> bool {
    ICONS.iter().any(|(n, _)| *n == name)
}

#[must_use]
pub fn source(name: &str) -> ImageSource<'static> {
    catalog().source(name)
}

/// Draw an icon at the source's 1.6 stroke weight in the current theme color.
pub fn paint(ui: &Ui, name: &str, rect: Rect, tint: Color32) {
    egui::Image::new(source(name))
        .tint(tint)
        .fit_to_exact_size(rect.size())
        .paint_at(ui, rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_workstation_panel_has_a_real_icon() {
        for panel in crate::docking::Panel::ALL {
            let name = panel.icon_name();
            assert!(
                catalog().contains(name),
                "{} maps to missing {name}",
                panel.id()
            );
        }
    }

    #[test]
    fn the_timing_toolbar_has_its_icons() {
        for name in [
            "chevron-left",
            "chevron-right",
            "mouse-pointer",
            "eye",
            "maximize-2",
            "copy",
            "rotate-cw",
        ] {
            assert!(catalog().contains(name), "missing {name}");
        }
    }

    #[test]
    fn the_drc_panel_has_its_icons() {
        for name in ["play", "locate", "funnel", "octagon-alert", "maximize"] {
            assert!(catalog().contains(name), "missing {name}");
        }
    }

    #[test]
    fn the_flyline_toggle_has_an_icon_of_its_own() {
        assert!(catalog().contains("eda-flyline"));
        for panel in crate::docking::Panel::ALL {
            assert_ne!(panel.icon_name(), "eda-flyline", "{}", panel.id());
        }
    }

    #[test]
    fn the_layers_tab_has_its_icons() {
        for name in [
            "eye",
            "eye-off",
            "eye-mixed",
            "pointer",
            "pointer-off",
            "pointer-mixed",
            "mouse-pointer",
            "funnel",
            "x",
            "locate",
            "bookmark",
            "plus",
            "chevron-right",
            "chevron-down",
        ] {
            assert!(catalog().contains(name), "missing {name}");
        }
    }

    #[test]
    fn release_dock_controls_have_real_chevron_icons() {
        for name in ["chevrons-left", "chevrons-right"] {
            assert!(catalog().contains(name), "missing {name}");
        }
    }
}
