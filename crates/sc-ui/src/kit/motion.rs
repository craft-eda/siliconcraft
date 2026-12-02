//! Motion tokens: two durations, two easings, loops, and the one camera tween.
//!
//! Everything builds on egui's own support: the style's `animation_time`, `animate_bool_*`,
//! `animate_value_with_time` and the easing functions of `emath`. With reduced motion every
//! duration is 0 and the loops stop.
//!
//! Reduced motion follows the saved preference only. The operating system setting is not read:
//! on macOS it is an accessibility query of the system frameworks, which needs `unsafe` or a
//! binding crate, and the workspace forbids `unsafe_code`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points, small counts and seconds between f32 and f64 are far below the precision limits"
)]

use egui::{Context, Id, emath::easing};

use crate::tiles::Camera;

/// Every interface transition: expand, toggle, chip state, hover (seconds).
pub const UI_SECS: f32 = 0.12;
/// An animated camera move: zoom to, fit (seconds).
pub const CAMERA_SECS: f32 = 0.25;
/// One turn of the running spinner (seconds).
pub const SPIN_SECS: f64 = 1.0;
/// One pass of the indeterminate bar (seconds).
pub const INDETERMINATE_SECS: f64 = 1.4;

/// The easing of things that appear or answer input.
#[must_use]
#[cfg(test)]
pub(crate) fn ease_out(t: f32) -> f32 {
    easing::cubic_out(t.clamp(0.0, 1.0))
}

/// The easing of camera moves and of the indeterminate bar.
#[must_use]
pub fn ease_in_out(t: f32) -> f32 {
    easing::cubic_in_out(t.clamp(0.0, 1.0))
}

#[derive(Clone, Copy, Default)]
struct Reduced(bool);

fn key() -> Id {
    Id::unique("sc-kit-reduced-motion")
}

/// Turns reduced motion on or off: the style's animation time is the UI duration or 0.
pub fn set_reduced(ctx: &Context, reduced: bool) {
    ctx.data_mut(|d| d.insert_temp(key(), Reduced(reduced)));
    let time = if reduced { 0.0 } else { UI_SECS };
    ctx.all_styles_mut(|s| s.animation_time = time);
}

/// True while reduced motion is on.
#[must_use]
pub fn reduced(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<Reduced>(key()))
        .is_some_and(|r| r.0)
}

/// The UI duration now: 0 with reduced motion.
#[must_use]
pub fn ui_secs(ctx: &Context) -> f32 {
    if reduced(ctx) { 0.0 } else { UI_SECS }
}

/// The camera duration now: 0 with reduced motion.
#[must_use]
pub fn camera_secs(ctx: &Context) -> f32 {
    if reduced(ctx) { 0.0 } else { CAMERA_SECS }
}

/// 0 to 1 as `on` changes, in the UI duration with the ease-out.
pub fn fade(ctx: &Context, id: Id, on: bool) -> f32 {
    ctx.animate_bool_with_time_and_easing(id, on, ui_secs(ctx), easing::cubic_out)
}

/// A value that follows `target` in the UI duration.
#[must_use]
pub fn follow(ctx: &Context, id: Id, target: f32) -> f32 {
    ctx.animate_value_with_time(id, target, ui_secs(ctx))
}

/// The phase of a loop of `period` seconds at `now`, 0 up to (not including) 1.
#[must_use]
pub fn loop_phase(now: f64, period: f64) -> f32 {
    if period.is_nan() || period <= 0.0 || !now.is_finite() {
        return 0.0;
    }
    (now.rem_euclid(period) / period) as f32
}

/// The turn of the spinner in radians at `now`; `None` with reduced motion (a static ring).
#[must_use]
pub fn spinner_angle(ctx: &Context) -> Option<f32> {
    if reduced(ctx) {
        return None;
    }
    let now = ctx.input(|i| i.time);
    ctx.request_repaint();
    Some(loop_phase(now, SPIN_SECS) * std::f32::consts::TAU)
}

/// The segment of the indeterminate bar as fractions of its width, `(start, end)`: 40 percent
/// wide, sliding from fully left of the bar to fully right of it with the in-out ease; a static
/// segment in the middle when `phase` is `None` (reduced motion). The ends may lie outside 0..1;
/// callers clip.
#[must_use]
pub fn indeterminate_segment(phase: Option<f32>) -> (f32, f32) {
    const WIDTH: f32 = 0.4;
    match phase {
        None => (0.3, 0.3 + WIDTH),
        Some(p) => {
            let start = -WIDTH + ease_in_out(p) * (1.0 + WIDTH);
            (start, start + WIDTH)
        }
    }
}

/// The segment of the indeterminate bar now, requesting the repaint that keeps it moving.
#[must_use]
pub fn indeterminate_now(ctx: &Context) -> (f32, f32) {
    if reduced(ctx) {
        return indeterminate_segment(None);
    }
    ctx.request_repaint();
    let now = ctx.input(|i| i.time);
    indeterminate_segment(Some(loop_phase(now, INDETERMINATE_SECS)))
}

/// One camera move: the centre moves along a line and the scale changes by a constant factor per
/// unit of eased progress, so a zoom feels even at every level. Every "zoom to" uses it.
#[derive(Clone, Copy, Debug)]
pub struct CameraTween {
    from: Camera,
    to: Camera,
    start: f64,
    duration: f64,
}

impl CameraTween {
    /// A move from `from` to `to` that starts at `start` (seconds) and takes `duration`.
    #[must_use]
    pub fn new(from: Camera, to: Camera, start: f64, duration: f64) -> Self {
        Self {
            from,
            to,
            start,
            duration,
        }
    }

    /// The camera it ends at.
    #[must_use]
    pub fn target(&self) -> Camera {
        self.to
    }

    /// The eased progress at `now`: 0 before the start, 1 from the end on (at once when the
    /// duration is 0 or not a number).
    #[must_use]
    pub fn progress(&self, now: f64) -> f32 {
        if self.duration.is_nan() || self.duration <= 0.0 || !now.is_finite() {
            return 1.0;
        }
        ease_in_out(((now - self.start) / self.duration).clamp(0.0, 1.0) as f32)
    }

    /// True from the end on.
    #[must_use]
    pub fn finished(&self, now: f64) -> bool {
        self.duration.is_nan()
            || self.duration <= 0.0
            || !now.is_finite()
            || now >= self.start + self.duration
    }

    /// The camera at `now`. The ends are exact; a scale that is not positive and finite on
    /// either side moves linearly.
    #[must_use]
    pub fn at(&self, now: f64) -> Camera {
        let p = f64::from(self.progress(now));
        if p >= 1.0 {
            return self.to;
        }
        if p <= 0.0 {
            return self.from;
        }
        let (a, b) = (self.from.scale, self.to.scale);
        let scale = if a > 0.0 && b > 0.0 && a.is_finite() && b.is_finite() {
            a * (b / a).powf(p)
        } else {
            a + (b - a) * p
        };
        Camera {
            center: [
                self.from.center[0] + (self.to.center[0] - self.from.center[0]) * p,
                self.from.center[1] + (self.to.center[1] - self.from.center[1]) * p,
            ],
            scale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(x: f64, y: f64, scale: f64) -> Camera {
        Camera {
            center: [x, y],
            scale,
        }
    }

    #[test]
    fn the_tokens_are_the_spec_values() {
        assert!((UI_SECS - 0.12).abs() < f32::EPSILON);
        assert!((CAMERA_SECS - 0.25).abs() < f32::EPSILON);
        assert!((SPIN_SECS - 1.0).abs() < f64::EPSILON);
        assert!((INDETERMINATE_SECS - 1.4).abs() < f64::EPSILON);
    }

    /// The files of `dir` below `src`, with their text up to the test module.
    fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_none_or(|n| n != "tests.rs")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                let end = text.find("\n#[cfg(test)]\nmod ").unwrap_or(text.len());
                let root =
                    std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.push((name, text[..end].to_owned()));
            }
        }
    }

    /// The camera is written only by the tween (`model.rs`) and by the three direct gestures of
    /// the canvas: the first fit, the pan and the wheel zoom (and the fit of a headless snapshot). Every "zoom to" goes through
    /// `Connected::zoom_to`.
    #[test]
    fn the_camera_is_written_only_at_the_allowed_sites() {
        let allowed = [
            ("model.rs", "self.cam = target;"),
            ("model.rs", "self.cam = t.at(now);"),
            ("canvas.rs", "c.cam = c.fit;"),
            ("canvas.rs", "c.cam = zoom_about("),
            ("canvas.rs", "c.cam.center[0] -="),
            ("canvas.rs", "c.cam.center[1] +="),
            ("snapshot.rs", "c.cam = cam;"),
        ];
        let mut files = Vec::new();
        sources(
            &std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src"),
            &mut files,
        );
        let mut used = [false; 7];
        let mut found = 0;
        for (file, text) in &files {
            for (n, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("").trim();
                for (at, _) in code.match_indices(".cam") {
                    let tail = &code[at + 4..];
                    if tail.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let assign = |s: &str| {
                        ["=", "+=", "-=", "*=", "/="]
                            .iter()
                            .any(|op| s.trim_start().starts_with(&format!("{op} ")))
                    };
                    let writes = assign(tail)
                        || tail.strip_prefix(".scale").is_some_and(assign)
                        || tail
                            .strip_prefix(".center[")
                            .and_then(|t| t.split_once(']'))
                            .is_some_and(|(_, rest)| assign(rest));
                    if !writes {
                        continue;
                    }
                    found += 1;
                    let site = allowed
                        .iter()
                        .position(|(f, p)| f == file && code.contains(p));
                    let Some(site) = site else {
                        panic!(
                            "{file}:{}: the camera is written outside the tween: {code}",
                            n + 1
                        );
                    };
                    used[site] = true;
                }
            }
        }
        assert!(found >= 6, "the scan found only {found} writes");
        assert!(used.iter().all(|u| *u), "an allowed site is gone: {used:?}");
    }

    #[test]
    fn easings_are_monotone_and_hit_both_ends() {
        for f in [ease_out, ease_in_out] {
            assert!(f(0.0).abs() < 1e-6);
            assert!((f(1.0) - 1.0).abs() < 1e-6);
            let mut last = 0.0;
            for i in 1..=100 {
                let v = f(i as f32 / 100.0);
                assert!(v >= last, "not monotone at {i}");
                last = v;
            }
        }
        // Out leads, in-out is symmetric.
        assert!(ease_out(0.25) > 0.25);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-6);
        assert!(ease_in_out(0.25) < 0.25);
        // Out of range clamps.
        assert!(ease_out(-1.0).abs() < 1e-6 && (ease_out(2.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn reduced_motion_sets_every_duration_and_the_style_to_zero() {
        let ctx = Context::default();
        set_reduced(&ctx, false);
        assert!((ui_secs(&ctx) - 0.12).abs() < f32::EPSILON);
        assert!((camera_secs(&ctx) - 0.25).abs() < f32::EPSILON);
        assert!((ctx.global_style().animation_time - 0.12).abs() < f32::EPSILON);
        assert!(spinner_angle(&ctx).is_some());
        set_reduced(&ctx, true);
        assert!(reduced(&ctx));
        assert!(ui_secs(&ctx).abs() < f32::EPSILON);
        assert!(camera_secs(&ctx).abs() < f32::EPSILON);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            assert!(ctx.style_of(theme).animation_time.abs() < f32::EPSILON);
        }
        assert!(spinner_angle(&ctx).is_none());
        let (a, b) = indeterminate_now(&ctx);
        assert!((a - 0.3).abs() < 1e-6 && (b - 0.7).abs() < 1e-6);
    }

    #[test]
    fn loops_wrap_and_the_indeterminate_segment_sweeps_across() {
        assert!(loop_phase(0.0, 1.0).abs() < 1e-6);
        assert!((loop_phase(2.25, 1.0) - 0.25).abs() < 1e-6);
        assert!((loop_phase(0.7, 1.4) - 0.5).abs() < 1e-6);
        assert!(loop_phase(-0.25, 1.0) > 0.7);
        assert!(loop_phase(1.0, 0.0).abs() < 1e-6);
        assert!(loop_phase(f64::NAN, 1.0).abs() < 1e-6);
        let (s0, e0) = indeterminate_segment(Some(0.0));
        assert!(
            (s0 + 0.4).abs() < 1e-6 && e0.abs() < 1e-6,
            "starts fully left"
        );
        let (s1, e1) = indeterminate_segment(Some(0.9999));
        assert!(s1 > 0.99 && e1 > 1.39, "ends fully right");
        let (sm, em) = indeterminate_segment(Some(0.5));
        assert!(
            (sm - 0.3).abs() < 1e-6 && (em - 0.7).abs() < 1e-6,
            "centred halfway"
        );
    }

    #[test]
    fn the_tween_starts_and_ends_exactly_and_is_monotone() {
        let t = CameraTween::new(cam(0.0, 0.0, 1.0), cam(100.0, -40.0, 16.0), 10.0, 0.25);
        let a = t.at(9.0);
        assert_eq!((a.center, a.scale), ([0.0, 0.0], 1.0), "before the start");
        let b = t.at(10.25);
        assert_eq!((b.center, b.scale), ([100.0, -40.0], 16.0), "at the end");
        assert!(!t.finished(10.1) && t.finished(10.25) && t.finished(99.0));
        let mut last = t.at(10.0);
        for i in 1..=25 {
            let c = t.at(10.0 + f64::from(i) * 0.01);
            assert!(c.scale >= last.scale && c.center[0] >= last.center[0]);
            assert!(c.center[1] <= last.center[1]);
            last = c;
        }
    }

    #[test]
    fn the_midpoint_is_the_geometric_mean_of_the_scales_and_the_middle_of_the_centres() {
        let t = CameraTween::new(cam(0.0, 0.0, 1.0), cam(100.0, 50.0, 16.0), 0.0, 1.0);
        let m = t.at(0.5);
        assert!((m.scale - 4.0).abs() < 1e-9, "{}", m.scale);
        assert!((m.center[0] - 50.0).abs() < 1e-9 && (m.center[1] - 25.0).abs() < 1e-9);
    }

    #[test]
    fn a_zero_duration_jumps_and_bad_numbers_do_not_poison_the_camera() {
        let to = cam(5.0, 6.0, 2.0);
        for d in [0.0, -1.0, f64::NAN] {
            let t = CameraTween::new(cam(0.0, 0.0, 1.0), to, 0.0, d);
            assert!(t.finished(0.0));
            assert_eq!(t.at(0.0).scale, 2.0);
            assert_eq!(t.at(0.0).center, [5.0, 6.0]);
        }
        let t = CameraTween::new(cam(0.0, 0.0, 0.0), to, 0.0, 1.0);
        let m = t.at(0.5);
        assert!(m.scale.is_finite() && m.scale > 0.0 && m.scale < 2.0);
        let t = CameraTween::new(cam(0.0, 0.0, 1.0), to, 0.0, 1.0);
        assert!(
            (t.at(f64::NAN).scale - 2.0).abs() < 1e-9,
            "a bad clock lands on the target"
        );
    }
}
