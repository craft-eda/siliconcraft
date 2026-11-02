# Application icon

`siliconcraft.svg` is the canonical supplied artwork, preserved byte for byte,
including its metadata. SHA-256:
`73df2efec4a11d1b48ff5d532deb8c508f1c23b6c1f7b76ce2cbed276c04cbc8`.

The brand palette is turquoise `#22D3C5`, navy `#141B24` and near-white
`#F4F7FA`. Canvas geometry cyan `#00FFFF` has a separate meaning.
The canonical SVG is not recoloured or masked. Generated PNG and ICNS tiles
preserve its colours and placement, with antialiased rounded corners baked into
their pixels. The corner radius is 112/512 of the content tile width, following
the [published application asset example](https://github.com/storytold/vectorcraft/blob/1a2a48580c1ced4ad3f088b9b8675b519f3db7f4/assets/app-icon/README.md).
The helper renders this rounded-rectangle mask through its existing SVG renderer.

- `siliconcraft-1024.png`: rounded full tile for general use.
- `siliconcraft-256.png`: rounded full tile for the title bar on every platform
  and the non-macOS viewport icon.
- `siliconcraft-macos-512.png`: runtime macOS Dock and app-switcher icon,
  with a rounded tile centered at 824/1024 of the transparent canvas width.
- `siliconcraft.icns`: packaging resource with the same margin at 16, 32,
  128, 256 and 512 points, each at 1x and 2x density. No installer is provided.

Normal application builds use the committed PNGs and need no image renderer.
To regenerate, create a fresh output directory, then run from the repository:

```sh
nix develop -c cargo xtask brand generate --source assets/app-icon/siliconcraft.svg --output /tmp/siliconcraft-icons
```

The helper refuses existing output files and symlinks. Review the fresh outputs
before replacing the committed generated assets. For a single bounded preview:

```sh
nix develop -c cargo xtask brand render --source assets/app-icon/siliconcraft.svg --output /tmp/siliconcraft-preview.png --size 32
```
