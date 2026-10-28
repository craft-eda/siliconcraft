# Native UI sources

The application chrome composition adapts the app bar, document strip, toolbar,
docking and status layout from the MIT-licensed source at
https://github.com/storytold/vectorcraft/tree/751c4ee1443b37a8c3044fa55e8f7ebbf46970fa/crates/ui-egui/src.
The copyright and licence are in `licenses/VectorCraft-MIT.txt`.
Shared UI dependencies and copied fonts/icons are documented in `sc-craft-adapter`.

SVG rendering depends on `arrayref` 0.3.9 through `tiny-skia` and `resvg`.
Its BSD-2-Clause notice is in `licenses/arrayref-BSD-2-Clause.txt`.
The pinned `epaint_default_fonts` 0.37.0 bundle includes fonts under the SIL
Open Font License and Ubuntu Font Licence. Their texts are retained in
`licenses/epaint-fonts-OFL.txt` and `licenses/epaint-fonts-UFL.txt`.
The repository's licence exceptions are limited to those package versions.

The toolbar and hint-strip presentation also adapts release 0.17.0:
https://github.com/storytold/vectorcraft/tree/43313f9451de7ab5b909801006b8881458f2bf04/crates/ui-egui/src.
The same retained MIT licence applies.

Toolbar geometry and interaction follow the current composition at
https://github.com/storytold/vectorcraft/tree/9997ff021503e4f323f084fb7e64618d209d0126/crates/ui-egui/src.
Docking presentation comes directly from the shared Craft dependency.
