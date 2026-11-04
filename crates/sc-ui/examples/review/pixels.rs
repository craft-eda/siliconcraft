//! Verify final readback pixels in regions projected from the actual source geometry.
use egui::{ColorImage, Pos2, Rect};

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutlineCheck {
    pub content: Rect,
    pub canvas: Rect,
    pub die: Rect,
    pub selected: Rect,
    /// Absent only in captures made before theme-aware pixel expectations.
    #[serde(default)]
    pub outline_colors: Option<[[u8; 3]; 2]>,
}
#[derive(Debug, serde::Serialize)]
pub struct Evidence {
    pub die_pixels: usize,
    pub selected_pixels: usize,
    pub die_sample: Option<Sample>,
    pub selected_sample: Option<Sample>,
}
#[derive(Debug, serde::Serialize)]
pub struct Sample {
    pub pixel: [usize; 2],
    pub rgba: [u8; 4],
}
impl Evidence {
    pub fn verify_selection(&self) -> Result<(), String> {
        if self.selected_pixels < 16 {
            return Err(format!(
                "Native click pixel acceptance failed: selected source outline pixels={} (requires at least 16)",
                self.selected_pixels
            ));
        }
        Ok(())
    }
    pub fn verify(&self) -> Result<(), String> {
        if self.die_pixels < 16 || self.selected_pixels < 16 {
            return Err(format!(
                "Native pixel acceptance failed: die outline pixels={}, selected source outline pixels={} (each requires at least 16)",
                self.die_pixels, self.selected_pixels
            ));
        }
        Ok(())
    }
}
impl OutlineCheck {
    pub fn with_style(mut self, style: &sc_render::RenderStyle) -> Self {
        self.outline_colors = Some([
            style
                .object(sc_render::ObjectRole::Die)
                .stroke
                .color
                .to_array()[..3]
                .try_into()
                .expect("RGB channels"),
            style
                .object(sc_render::ObjectRole::Selection)
                .stroke
                .color
                .to_array()[..3]
                .try_into()
                .expect("RGB channels"),
        ]);
        self
    }
    pub fn from_session(session: &sc_ui::Session, content: Rect) -> Result<Self, String> {
        let selected = session
            .inspection
            .full_bounds
            .or_else(|| {
                session.inspection.net.as_ref().and_then(|page| {
                    page.data
                        .endpoints
                        .iter()
                        .find_map(|endpoint| match endpoint.geometry {
                            sc_view::response::EndpointGeometry::Available { bounds, .. } => {
                                Some(bounds)
                            }
                            sc_view::response::EndpointGeometry::Unavailable { .. } => None,
                        })
                })
            })
            .ok_or("Pixel check requires full selected source bounds")?;
        Self::from_bounds(session, content, selected)
    }
    pub fn from_bounds(
        session: &sc_ui::Session,
        content: Rect,
        selected: [i32; 4],
    ) -> Result<Self, String> {
        let die = session
            .die
            .ok_or("Pixel check requires actual source die bounds")?;
        let screen = |bounds: sc_render::Rect| {
            Rect::from_two_pos(
                session.viewport.world_to_screen([bounds.x, bounds.y]),
                session
                    .viewport
                    .world_to_screen([bounds.x + bounds.width, bounds.y + bounds.height]),
            )
        };
        let [x, y, right, top] = selected.map(f64::from);
        Ok(Self {
            outline_colors: None,
            content,
            canvas: session.canvas.ok_or("Pixel check requires native canvas")?,
            die: screen(die),
            selected: screen(sc_render::Rect {
                x,
                y,
                width: right - x,
                height: top - y,
            }),
        })
    }
    pub fn measure(&self, image: &ColorImage) -> Evidence {
        self.measure_pixels(image.size, image.pixels.iter().map(egui::Color32::to_array))
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "native image dimensions are bounded by the capture byte cap"
    )]
    fn measure_pixels(
        &self,
        size: [usize; 2],
        pixels: impl IntoIterator<Item = [u8; 4]>,
    ) -> Evidence {
        let sx = size[0] as f32 / self.content.width();
        let sy = size[1] as f32 / self.content.height();
        let mut evidence = Evidence {
            die_pixels: 0,
            selected_pixels: 0,
            die_sample: None,
            selected_sample: None,
        };
        if size[0] == 0 || size[1] == 0 {
            return evidence;
        }
        for (index, rgba) in pixels.into_iter().enumerate() {
            let point = Pos2::new(
                self.content.left() + ((index % size[0]) as f32 + 0.5) / sx,
                self.content.top() + ((index / size[0]) as f32 + 0.5) / sy,
            );
            if !self.canvas.contains(point) {
                continue;
            }
            let [r, g, b, a] = rgba;
            if a < 200 {
                continue;
            }
            if self.die.expand(3.0).contains(point)
                && !self.die.shrink(3.0).contains(point)
                && self.outline_colors.map_or(
                    (48..=200).contains(&r) && r.abs_diff(g) <= 4 && r.abs_diff(b) <= 4,
                    |colors| {
                        [r, g, b]
                            .into_iter()
                            .zip(colors[0])
                            .all(|(actual, expected)| actual.abs_diff(expected) <= 4)
                    },
                )
            {
                evidence.die_pixels += 1;
                evidence.die_sample.get_or_insert(Sample {
                    pixel: [index % size[0], index / size[0]],
                    rgba,
                });
            }
            if self.selected.expand(8.0).contains(point)
                && !self.selected.shrink(2.0).contains(point)
                && self.outline_colors.map_or(
                    r >= 170 && (45..=150).contains(&g) && b <= 150 && r.saturating_sub(g) > 50,
                    |colors| {
                        [r, g, b]
                            .into_iter()
                            .zip(colors[1])
                            .all(|(actual, expected)| actual.abs_diff(expected) <= 4)
                    },
                )
            {
                evidence.selected_pixels += 1;
                evidence.selected_sample.get_or_insert(Sample {
                    pixel: [index % size[0], index / size[0]],
                    rgba,
                });
            }
        }
        evidence
    }
}

/// Inspect an existing owned capture without starting a window or service.
pub fn verify_existing(path: &std::path::Path) -> Result<serde_json::Value, String> {
    use std::io::{BufReader, Read};
    let mut metadata = Vec::new();
    std::fs::File::open(path.with_extension("json"))
        .map_err(|e| e.to_string())?
        .take(262_145)
        .read_to_end(&mut metadata)
        .map_err(|e| e.to_string())?;
    if metadata.len() > 262_144 {
        return Err("Capture metadata exceeds 256 KiB".into());
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&metadata).map_err(|e| e.to_string())?;
    let check: OutlineCheck = serde_json::from_value(metadata["raw_pixels"]["expectation"].clone())
        .map_err(|e| e.to_string())?;
    let decoder = png::Decoder::new(BufReader::new(
        std::fs::File::open(path).map_err(|e| e.to_string())?,
    ));
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    if reader.info().color_type != png::ColorType::Rgba
        || reader.info().bit_depth != png::BitDepth::Eight
    {
        return Err("Native capture must be 8-bit RGBA PNG".into());
    }
    // A fixed policy buffer, never an allocation sized by file dimensions.
    let mut bytes = vec![0; 128 * 1024 * 1024];
    let info = reader.next_frame(&mut bytes).map_err(|e| e.to_string())?;
    let size = [
        usize::try_from(info.width).map_err(|e| e.to_string())?,
        usize::try_from(info.height).map_err(|e| e.to_string())?,
    ];
    let evidence = check.measure_pixels(
        size,
        bytes[..info.buffer_size()]
            .as_chunks::<4>()
            .0
            .iter()
            .copied(),
    );
    match metadata["raw_pixels"]["required"].as_str() {
        Some("selected-instance") => {
            if !metadata["source"]["click"].is_object() {
                return Err(
                    "Selected-instance pixel check requires explicit click witness metadata".into(),
                );
            }
            evidence.verify_selection()?;
        }
        None | Some("die-and-selection") => evidence.verify()?,
        Some(other) => return Err(format!("Unknown native pixel requirement: {other}")),
    }
    let raw = &metadata["raw_pixels"]["evidence"];
    if raw["die_pixels"].as_u64()
        != Some(u64::try_from(evidence.die_pixels).map_err(|e| e.to_string())?)
        || raw["selected_pixels"].as_u64()
            != Some(u64::try_from(evidence.selected_pixels).map_err(|e| e.to_string())?)
    {
        return Err("Decoded PNG outline pixels differ from captured raw evidence".into());
    }
    Ok(
        serde_json::json!({"file":path,"decoded_png":evidence,"recorded_raw":raw,"outline_counts_equal":true}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(serde::Deserialize, serde::Serialize)]
    struct SavedWitness {
        raw_pixels: RecordedPixels,
    }
    #[derive(serde::Deserialize, serde::Serialize)]
    struct RecordedPixels {
        expectation: OutlineCheck,
        evidence: RecordedEvidence,
    }
    #[derive(serde::Deserialize, serde::Serialize)]
    struct RecordedEvidence {
        die_pixels: usize,
        selected_pixels: usize,
        die_sample: Option<RecordedSample>,
        selected_sample: Option<RecordedSample>,
    }
    #[derive(serde::Deserialize, serde::Serialize)]
    struct RecordedSample {
        pixel: [usize; 2],
        rgba: [u8; 4],
    }

    #[test]
    #[ignore = "requires explicit retained SC_UI_SAVED_CAPTURE PNG path list and matching metadata"]
    fn actual_saved_png_matches_recorded_readback() {
        let paths =
            std::env::var_os("SC_UI_SAVED_CAPTURE").expect("explicit capture PNG paths required");
        for path in std::env::split_paths(&paths) {
            verify_saved_capture(&path);
        }
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "actual capture dimensions fit the existing fixed 128MiB PNG policy buffer"
    )]
    fn verify_saved_capture(path: &std::path::Path) {
        // Unknown large source/geometry fields are streamed through IgnoredAny;
        // only the fixed expectation, counters and samples become owned values.
        let recorded: SavedWitness = serde_json::from_reader(std::io::BufReader::new(
            std::fs::File::open(path.with_extension("json")).unwrap(),
        ))
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let filtered = directory.path().join("capture.png");
        std::fs::copy(path, &filtered).unwrap();
        std::fs::write(
            filtered.with_extension("json"),
            serde_json::to_vec(&recorded).unwrap(),
        )
        .unwrap();
        let result = verify_existing(&filtered);
        eprintln!("saved capture {}: {result:?}", path.display());
        let decoded = result.expect("saved PNG differs from recorded readback");
        assert_eq!(
            decoded["decoded_png"]["die_sample"],
            decoded["recorded_raw"]["die_sample"]
        );
        assert_eq!(
            decoded["decoded_png"]["selected_sample"],
            decoded["recorded_raw"]["selected_sample"]
        );
        let decoder =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut bytes = vec![0; 128 * 1024 * 1024];
        let info = reader.next_frame(&mut bytes).unwrap();
        let width = usize::try_from(info.width).unwrap();
        let check = recorded.raw_pixels.expectation;
        let sx = info.width as f32 / check.content.width();
        let sy = info.height as f32 / check.content.height();
        let mut purple = 0;
        let mut cyan = 0;
        let mut samples = [None, None];
        for (index, rgba) in bytes[..info.buffer_size()]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            let point = Pos2::new(
                check.content.left() + ((index % width) as f32 + 0.5) / sx,
                check.content.top() + ((index / width) as f32 + 0.5) / sy,
            );
            if !check.canvas.contains(point) {
                continue;
            }
            let color = match *rgba {
                [210, 140, 240, 255] => {
                    purple += 1;
                    Some(0)
                }
                [0, 255, 255, 255] => {
                    cyan += 1;
                    Some(1)
                }
                _ => None,
            };
            if let Some(color) = color {
                samples[color].get_or_insert(([index % width, index / width], *rgba));
            }
        }
        eprintln!(
            "saved PNG actual canvas source pixels: purple={purple}, cyan={cyan}, first exact RGBA samples={samples:?}"
        );
        assert!(
            purple > 0 && cyan > 0,
            "saved PNG omits the actual source layer colors"
        );
    }
    #[test]
    fn themed_outline_gate_rejects_old_palette_and_accepts_resolved_tokens() {
        let all = Rect::from_min_max(Pos2::ZERO, Pos2::new(160.0, 160.0));
        let mut style = sc_render::RenderStyle::neutral(&egui::Visuals::dark());
        style.objects[sc_render::ObjectRole::Die as usize] =
            sc_render::GeometryStyle::outline(egui::Color32::GREEN);
        style.objects[sc_render::ObjectRole::Selection as usize] =
            sc_render::GeometryStyle::outline(egui::Color32::WHITE);
        let check = OutlineCheck {
            content: all,
            canvas: all,
            die: Rect::from_min_max(Pos2::new(20.0, 20.0), Pos2::new(140.0, 140.0)),
            selected: Rect::from_min_max(Pos2::new(40.0, 40.0), Pos2::new(80.0, 80.0)),
            outline_colors: None,
        }
        .with_style(&style);
        let mut image = ColorImage::filled([160, 160], egui::Color32::BLACK);
        for x in 20..140 {
            image.pixels[20 * 160 + x] = egui::Color32::GRAY;
        }
        for x in 40..80 {
            image.pixels[36 * 160 + x] = egui::Color32::from_rgb(240, 106, 82);
        }
        let wrong = check.measure(&image);
        assert_eq!((wrong.die_pixels, wrong.selected_pixels), (0, 0));
        for x in 20..140 {
            image.pixels[20 * 160 + x] = egui::Color32::GREEN;
        }
        for x in 40..80 {
            image.pixels[36 * 160 + x] = egui::Color32::WHITE;
        }
        let correct = check.measure(&image);
        assert_eq!((correct.die_pixels, correct.selected_pixels), (120, 40));
        assert!(correct.verify().is_ok());
    }

    #[test]
    fn selected_cell_pixel_gate_is_explicit_and_does_not_weaken_ordinary_capture() {
        let all = Rect::from_min_max(Pos2::ZERO, Pos2::new(160.0, 160.0));
        let check = OutlineCheck {
            outline_colors: None,
            content: all,
            canvas: all,
            die: Rect::from_min_max(Pos2::new(200.0, 200.0), Pos2::new(400.0, 400.0)),
            selected: Rect::from_min_max(Pos2::new(40.0, 40.0), Pos2::new(80.0, 80.0)),
        };
        let mut image = ColorImage::filled([160, 160], egui::Color32::BLACK);
        assert!(
            check
                .measure(&image)
                .verify_selection()
                .unwrap_err()
                .contains("outline pixels=0")
        );
        for x in 36..84 {
            image.pixels[36 * 160 + x] = egui::Color32::from_rgb(240, 106, 82);
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cell.png");
        super::super::save(&path, &image).unwrap();
        let mut metadata = serde_json::json!({"source":{"click":{"expected":"independent source"}},"raw_pixels":{"expectation":check,"evidence":check.measure(&image),"required":"selected-instance"}});
        let write = |metadata: &serde_json::Value| {
            std::fs::write(
                path.with_extension("json"),
                serde_json::to_vec(metadata).unwrap(),
            )
            .unwrap()
        };
        write(&metadata);
        assert_eq!(
            verify_existing(&path).unwrap()["decoded_png"]["selected_pixels"],
            48
        );
        metadata["source"]["click"] = serde_json::Value::Null;
        write(&metadata);
        assert!(
            verify_existing(&path)
                .unwrap_err()
                .contains("requires explicit click witness")
        );
        metadata["raw_pixels"]["required"] = serde_json::json!("die-and-selection");
        write(&metadata);
        assert!(
            verify_existing(&path)
                .unwrap_err()
                .contains("die outline pixels=0")
        );
        metadata["raw_pixels"]["required"] = serde_json::json!("unknown");
        write(&metadata);
        assert_eq!(
            verify_existing(&path).unwrap_err(),
            "Unknown native pixel requirement: unknown"
        );
    }
    #[test]
    fn pixel_gate_rejects_missing_outlines_and_accepts_source_region_strokes() {
        let all = Rect::from_min_max(Pos2::ZERO, Pos2::new(160.0, 160.0));
        let check = OutlineCheck {
            outline_colors: None,
            content: all,
            canvas: all,
            die: Rect::from_min_max(Pos2::new(20.0, 20.0), Pos2::new(140.0, 140.0)),
            selected: Rect::from_min_max(Pos2::new(40.0, 40.0), Pos2::new(80.0, 80.0)),
        };
        let mut image = ColorImage::filled([160, 160], egui::Color32::BLACK);
        assert_eq!(
            check.measure(&image).verify().unwrap_err(),
            "Native pixel acceptance failed: die outline pixels=0, selected source outline pixels=0 (each requires at least 16)"
        );
        for x in 20..140 {
            image.pixels[20 * 160 + x] = egui::Color32::from_gray(128);
        }
        for x in 36..84 {
            image.pixels[36 * 160 + x] = egui::Color32::from_rgb(240, 106, 82);
        }
        let evidence = check.measure(&image);
        assert_eq!(evidence.die_pixels, 120);
        assert_eq!(evidence.selected_pixels, 48);
        assert!(evidence.verify().is_ok());
        // Row-colored pixels on the same source edge cannot stand in for the
        // actual gray die witness.
        for x in 20..140 {
            image.pixels[20 * 160 + x] = egui::Color32::from_rgb(136, 68, 68);
        }
        let occluded = check.measure(&image);
        assert_eq!(occluded.die_pixels, 0);
        assert_eq!(occluded.selected_pixels, 48);
        assert!(
            occluded
                .verify()
                .unwrap_err()
                .contains("die outline pixels=0")
        );
    }
    #[test]
    fn decoded_png_must_match_recorded_raw_outline_pixels() {
        let all = Rect::from_min_max(Pos2::ZERO, Pos2::new(160.0, 160.0));
        let check = OutlineCheck {
            outline_colors: None,
            content: all,
            canvas: all,
            die: Rect::from_min_max(Pos2::new(20.0, 20.0), Pos2::new(140.0, 140.0)),
            selected: Rect::from_min_max(Pos2::new(40.0, 40.0), Pos2::new(80.0, 80.0)),
        };
        let mut image = ColorImage::filled([160, 160], egui::Color32::BLACK);
        for x in 20..140 {
            image.pixels[20 * 160 + x] = egui::Color32::from_gray(128);
        }
        for x in 36..84 {
            image.pixels[36 * 160 + x] = egui::Color32::from_rgb(240, 106, 82);
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("capture.png");
        super::super::save(&path, &image).unwrap();
        let metadata = serde_json::json!({"raw_pixels":{"expectation":check,"evidence":check.measure(&image)}});
        std::fs::write(
            path.with_extension("json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        let decoded = verify_existing(&path).unwrap();
        assert_eq!(decoded["decoded_png"]["die_pixels"], 120);
        assert_eq!(decoded["decoded_png"]["selected_pixels"], 48);
        assert_eq!(
            decoded["decoded_png"]["selected_sample"]["rgba"],
            serde_json::json!([240, 106, 82, 255])
        );
        image.pixels[20 * 160 + 20] = egui::Color32::BLACK;
        super::super::save(&path, &image).unwrap();
        assert_eq!(
            verify_existing(&path).unwrap_err(),
            "Decoded PNG outline pixels differ from captured raw evidence"
        );
    }
}
