# Source notices

The docking and menu behavior uses `craft-ui` and `craft-menu` directly from craft-libs revision `b4afa6d22ae41bd36524c32dbcab3ff257ae4cdd`. The shared workspace model and transactions remain the docking authority.

`src/theme.rs` adapts the four brightness palettes, egui style values, and interface font setup from `crates/ui-egui/src/theme.rs` in VectorCraft revision `751c4ee1443b37a8c3044fa55e8f7ebbf46970fa`. The source is dual licensed under MIT or Apache-2.0; copies are `LICENSE-MIT` and `LICENSE-APACHE`.

The unmodified Inter and JetBrains Mono font files come from the same revision's `assets/fonts/`. Their SIL Open Font License 1.1 notices are `assets/fonts/OFL-Inter.txt` and `assets/fonts/OFL-JetBrainsMono.txt`.

`src/docking.rs` adapts the `DockStyle` values, document tab, iconic panel structure, and `DockContent::group_header` extension from `crates/ui-egui/src/panel_docking.rs` and `chrome.rs` in the pinned VectorCraft revision. `crates/sc-ui/src/app.rs` adapts the application bar, tool rail, status bar, and native viewport arrangement from that revision's `chrome.rs`, `toolbar.rs`, and `apps/vectorcraft/src/main.rs`. `src/window.rs` uses the pinned Craft `window` crate for frame choice, titlebar drag, double-click action, and macOS movable state. These source modules are dual licensed under MIT or Apache-2.0, with copies of both licenses in this crate.

`src/icons.rs` uses `craft-ui::icons::SvgIconSet` to prepare the SVGs copied from the pinned VectorCraft revision's `assets/icons/`. The SVG files retain their original license comments. Lucide icons are covered by the ISC and Feather notices in `assets/icons/LICENSE-lucide.txt`. The custom `dc-*.svg` icons are covered by VectorCraft's MIT or Apache-2.0 license copies in this crate.

`assets/icons/eda-hierarchy.svg`, `eda-timing-path.svg`, and `eda-cell.svg` adapt the project-owned EDA symbol paths from the approved workstation prototype at `.scratch/ui-build/ui/mockups/icons/eda.svg`.

The toolbar and hint strip also adapt source from commit `43313f9451de7ab5b909801006b8881458f2bf04`. Toolbar geometry and hit regions are checked against `9997ff021503e4f323f084fb7e64618d209d0126`. Docking presentation uses the shared library directly. These sources carry the same MIT or Apache-2.0 licenses retained here.
