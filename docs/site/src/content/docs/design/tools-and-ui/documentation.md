---
title: Documentation interface
description: Typography, reading surfaces and navigation in the documentation.
---

## Decision

The documentation uses a Technical Atlas theme over Starlight. A white reading surface,
turquoise links and quiet rules keep prose separate from navigation. Dark mode uses a navy
surface with lighter turquoise links. Starlight owns the navigation, search, theme selection
and the contents rail, including their mobile layouts and keyboard behavior.

DM Sans is self-hosted from the checked-in variable font under the SIL Open Font License
1.1 [@dm-sans-font]. Prose, headings, controls and chart labels share this face. Code uses
the system monospace stack. Paragraphs and lists have a maximum width of 74 characters;
tables, diagrams and charts can use the full content column.

The header uses the canonical application SVG unchanged, with rounded clipping in CSS.
Notes use the native application's stroke icons, a subdued surface and horizontal rules.
Their titles retain the note type in text. Prose links are underlined. Focus, selection,
scrollbars and text cursors use the same theme tokens.

## Evidence

The theme is in `src/styles/atlas.css`. It supplies both palettes through Starlight's
existing CSS variables, so switching themes does not require a second component tree.
The font is one local file, about 234 KiB, shared by all pages. It uses `font-display: swap`
so text remains visible while the font loads. The header references the canonical SVG
directly; the build emits the font and icon assets with content hashes.

## What would change this

A measured reading or navigation problem at a supported viewport would change the spacing
or type scale. A font loading cost that materially delays reading would justify a smaller
font subset. A Starlight change to navigation or theme behavior would require checking the
CSS overrides against its rendered markup.

