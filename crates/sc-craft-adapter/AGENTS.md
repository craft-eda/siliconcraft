# sc-craft-adapter

Layer 7 native interface integration. Owns Craft docking, menus, theme, interface fonts and application brand assets. Canonical app artwork and platform exports are in root `assets/app-icon/`; `brand` exposes the runtime PNG. It has no design database or engine dependency. Panel identities are stable serialized values. Reject an invalid workspace and let the app display the error; only an explicit Reset replaces it. Keep the canvas protected and use shared Craft layout transactions. Source and font notices are in `SOURCE-NOTICES.md` and `assets/fonts/`.

Run tests with `nix develop -c cargo nextest run -p sc-craft-adapter`.
