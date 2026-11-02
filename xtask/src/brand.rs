//! Bounded, reproducible artwork preparation for native application identity.

use std::{fs, io::Write, path::PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use resvg::{tiny_skia, usvg};

#[derive(Subcommand)]
pub enum Action {
    /// Generate all native assets into an existing directory, refusing existing files.
    Generate {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Render a transparent square PNG. Refuses to replace any existing destination.
    Render {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, value_parser = clap::value_parser!(u32).range(16..=1024))]
        size: u32,
    },
}

pub fn run(action: Action) -> Result<()> {
    match action {
        Action::Generate { source, output } => generate(&fs::read(source)?, &output),
        Action::Render {
            source,
            output,
            size,
        } => {
            let data = fs::read(&source).with_context(|| format!("read {}", source.display()))?;
            let png = render(&data, size)?.encode_png()?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&output)
                .with_context(|| format!("create fresh output {}", output.display()))?;
            file.write_all(&png)?;
            Ok(())
        }
    }
}

fn render(data: &[u8], size: u32) -> Result<tiny_skia::Pixmap> {
    render_scaled(data, size, 1.0)
}

// The published application asset reference uses rx=112 on a 512-wide tile.
const TILE_MASK: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512"><rect width="512" height="512" rx="112" fill="white"/></svg>"#;

fn render_scaled(data: &[u8], size: u32, content_scale: f32) -> Result<tiny_skia::Pixmap> {
    ensure!(
        (16..=1024).contains(&size),
        "icon size must be in 16..=1024"
    );
    let tree = usvg::Tree::from_data(data, &usvg::Options::default())?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size).context("allocate bounded icon")?;
    let size = f32::from(u16::try_from(size)?);
    let scale = (size / tree.size().width()).min(size / tree.size().height()) * content_scale;
    let x = (size - tree.size().width() * scale) / 2.0;
    let y = (size - tree.size().height() * scale) / 2.0;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale).post_translate(x, y),
        &mut pixmap.as_mut(),
    );
    // Bake its antialiased corners into every export, inside any platform margin.
    let mask_tree = usvg::Tree::from_str(TILE_MASK, &usvg::Options::default())?;
    let mut mask = tiny_skia::Pixmap::new(pixmap.width(), pixmap.height())
        .context("allocate bounded icon mask")?;
    let tile_size = size * content_scale;
    let inset = (size - tile_size) / 2.0;
    resvg::render(
        &mask_tree,
        tiny_skia::Transform::from_scale(tile_size / 512.0, tile_size / 512.0)
            .post_translate(inset, inset),
        &mut mask.as_mut(),
    );
    pixmap.apply_mask(&tiny_skia::Mask::from_pixmap(
        mask.as_ref(),
        tiny_skia::MaskType::Alpha,
    ));
    Ok(pixmap)
}

const TYPES: [icns::IconType; 10] = {
    use icns::IconType::{
        RGBA32_16x16, RGBA32_16x16_2x, RGBA32_32x32, RGBA32_32x32_2x, RGBA32_128x128,
        RGBA32_128x128_2x, RGBA32_256x256, RGBA32_256x256_2x, RGBA32_512x512, RGBA32_512x512_2x,
    };
    [
        RGBA32_16x16,
        RGBA32_16x16_2x,
        RGBA32_32x32,
        RGBA32_32x32_2x,
        RGBA32_128x128,
        RGBA32_128x128_2x,
        RGBA32_256x256,
        RGBA32_256x256_2x,
        RGBA32_512x512,
        RGBA32_512x512_2x,
    ]
};

fn icns_bytes(data: &[u8]) -> Result<Vec<u8>> {
    let mut family = icns::IconFamily::new();
    for kind in TYPES {
        let png = render_scaled(data, kind.pixel_width(), 824.0 / 1024.0)?.encode_png()?;
        let image = icns::Image::read_png(std::io::Cursor::new(png))?;
        family.add_icon_with_type(&image, kind)?;
    }
    let mut bytes = Vec::new();
    family.write(&mut bytes)?;
    Ok(bytes)
}

fn generate(data: &[u8], output: &std::path::Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(output)?.is_dir(),
        "output must be an existing directory, not a symlink"
    );
    let files = [
        ("siliconcraft-1024.png", render(data, 1024)?.encode_png()?),
        ("siliconcraft-256.png", render(data, 256)?.encode_png()?),
        (
            "siliconcraft-macos-512.png",
            render_scaled(data, 512, 824.0 / 1024.0)?.encode_png()?,
        ),
        ("siliconcraft.icns", icns_bytes(data)?),
    ];
    // Validate every destination before writing any asset, including dangling symlinks.
    for (name, _) in &files {
        ensure!(
            fs::symlink_metadata(output.join(name))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "output already exists or cannot be inspected: {}",
            output.join(name).display()
        );
    }
    for (name, bytes) in files {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output.join(name))?
            .write_all(&bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const SOURCE: &[u8] = include_bytes!("../../assets/app-icon/siliconcraft.svg");

    // Removing the generation mask must fail both tests, even with Dock margins.
    // Render the unchanged source independently to check pixels outside the corners.
    fn original_pixels(size: u32, scale: f32, inset: f32) -> tiny_skia::Pixmap {
        let tree = usvg::Tree::from_data(SOURCE, &usvg::Options::default()).unwrap();
        let mut pixmap = tiny_skia::Pixmap::new(size, size).unwrap();
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale).post_translate(inset, inset),
            &mut pixmap.as_mut(),
        );
        pixmap
    }

    #[test]
    fn full_tile_has_rounded_corners_and_unchanged_artwork() {
        let full = render(SOURCE, 256).unwrap();
        for (x, y) in [(0, 0), (12, 12), (243, 12), (12, 243), (243, 243)] {
            assert_eq!(full.pixel(x, y).unwrap().alpha(), 0, "corner {x},{y}");
        }
        for (x, y) in [
            (128, 128),
            (128, 0),
            (0, 128),
            (255, 128),
            (128, 255),
            (32, 16),
        ] {
            assert_eq!(full.pixel(x, y).unwrap().alpha(), 255, "interior {x},{y}");
        }
        // 256-wide tile: radius 56. The central cross is outside every corner.
        let original = original_pixels(256, 0.25, 0.0);
        for y in 0..256 {
            for x in 0..256 {
                if (56..200).contains(&x) || (56..200).contains(&y) {
                    assert_eq!(full.pixel(x, y), original.pixel(x, y), "artwork {x},{y}");
                }
            }
        }
    }

    #[test]
    fn macos_tile_rounds_inside_margin_and_preserves_artwork() {
        let tile = render_scaled(SOURCE, 512, 824.0 / 1024.0).unwrap();
        // 412-wide content starts at 50; these are inside the former square tile.
        for (x, y) in [(0, 0), (50, 50), (64, 64), (447, 64), (64, 447), (447, 447)] {
            assert_eq!(tile.pixel(x, y).unwrap().alpha(), 0, "corner {x},{y}");
        }
        for (x, y) in [
            (256, 256),
            (256, 50),
            (50, 256),
            (461, 256),
            (256, 461),
            (100, 80),
        ] {
            assert_eq!(tile.pixel(x, y).unwrap().alpha(), 255, "interior {x},{y}");
        }
        assert_eq!(tile.pixel(256, 49).unwrap().alpha(), 0);
        assert_eq!(tile.pixel(256, 462).unwrap().alpha(), 0);
        // The content radius is 90.125, rather than 112 on the 512-wide canvas.
        let original = original_pixels(512, 412.0 / 1024.0, 50.0);
        for y in 0..512 {
            for x in 0..512 {
                if (141..371).contains(&x) || (141..371).contains(&y) {
                    assert_eq!(tile.pixel(x, y), original.pixel(x, y), "artwork {x},{y}");
                }
            }
        }
    }

    #[test]
    fn artwork_dimensions_pixels_and_margin() {
        let full = render(SOURCE, 32).unwrap();
        assert_eq!((full.width(), full.height()), (32, 32));
        let margin = render_scaled(SOURCE, 512, 824.0 / 1024.0).unwrap();
        assert_eq!(margin.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(margin.pixel(256, 256).unwrap().alpha(), 255);
        assert!(
            full.pixels()
                .iter()
                .any(|p| p.green() > p.red().saturating_add(50))
        );
        assert!(
            full.pixels()
                .iter()
                .any(|p| p.red() > 200 && p.green() > 200)
        );
        assert!(full.pixels().iter().any(|p| p.red() < 80 && p.green() < 80));
    }

    #[test]
    fn icns_roundtrip_all_density_variants_is_deterministic() {
        let bytes = icns_bytes(SOURCE).unwrap();
        assert_eq!(bytes, icns_bytes(SOURCE).unwrap());
        let family = icns::IconFamily::read(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(family.available_icons(), TYPES);
        for kind in TYPES {
            let image = family.get_icon_with_type(kind).unwrap();
            assert_eq!(
                (image.width(), image.height()),
                (kind.pixel_width(), kind.pixel_height())
            );
            let expected_png = render_scaled(SOURCE, kind.pixel_width(), 824.0 / 1024.0)
                .unwrap()
                .encode_png()
                .unwrap();
            let expected = icns::Image::read_png(std::io::Cursor::new(expected_png)).unwrap();
            assert_eq!(image.data(), expected.data());
        }
    }

    #[test]
    fn refuses_existing_output_before_writing_any_assets() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("siliconcraft.icns"), b"keep").unwrap();
        let error = generate(SOURCE, dir.path()).unwrap_err().to_string();
        assert!(error.contains("output already exists"), "{error}");
        assert_eq!(
            fs::read(dir.path().join("siliconcraft.icns")).unwrap(),
            b"keep"
        );
        assert!(!dir.path().join("siliconcraft-1024.png").exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_dangling_output_symlink_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("siliconcraft-1024.png");
        std::os::unix::fs::symlink("absent", &link).unwrap();
        assert!(
            generate(SOURCE, dir.path())
                .unwrap_err()
                .to_string()
                .contains("output already exists")
        );
        assert_eq!(fs::read_link(link).unwrap(), PathBuf::from("absent"));
        assert!(!dir.path().join("siliconcraft-256.png").exists());
        assert!(!dir.path().join("absent").exists());
    }

    #[test]
    fn committed_exports_match_canonical_source() {
        use sha2::{Digest, Sha256};
        use std::fmt::Write as _;
        let mut hash = String::with_capacity(64);
        for byte in Sha256::digest(SOURCE) {
            write!(&mut hash, "{byte:02x}").unwrap();
        }
        assert_eq!(
            hash,
            "73df2efec4a11d1b48ff5d532deb8c508f1c23b6c1f7b76ce2cbed276c04cbc8"
        );
        assert_eq!(
            render(SOURCE, 1024).unwrap().encode_png().unwrap(),
            include_bytes!("../../assets/app-icon/siliconcraft-1024.png")
        );
        assert_eq!(
            render(SOURCE, 256).unwrap().encode_png().unwrap(),
            include_bytes!("../../assets/app-icon/siliconcraft-256.png")
        );
        assert_eq!(
            render_scaled(SOURCE, 512, 824.0 / 1024.0)
                .unwrap()
                .encode_png()
                .unwrap(),
            include_bytes!("../../assets/app-icon/siliconcraft-macos-512.png")
        );
        assert_eq!(
            icns_bytes(SOURCE).unwrap(),
            include_bytes!("../../assets/app-icon/siliconcraft.icns")
        );
    }
}
