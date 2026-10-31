// Copyright 2025 OpenAI
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// Modified for SiliconCraft.

//! The shimmer of the running phase and the animated dot, adapted from Codex `shimmer.rs`
//! and `motion.rs`. The time comes in as milliseconds, so the output is a pure function of
//! its arguments. The terminal colours are not queried: the band moves from a mid grey to
//! white with true colour, else it is a dim, plain and bold step.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

/// One sweep of the band, in milliseconds.
const SWEEP_MS: u64 = 2_000;
const PADDING: usize = 10;
const BAND_HALF_WIDTH: f32 = 5.0;
/// The period of the blink without true colour, in milliseconds.
const BLINK_MS: u64 = 600;

/// Whether the environment advertises true colour (`COLORTERM`).
#[must_use]
pub fn truecolor_from(colorterm: Option<&str>) -> bool {
    matches!(colorterm, Some("truecolor" | "24bit"))
}

fn blend(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let mix = |x: u8, y: u8| -> u8 {
        let v = f32::from(x) * t + f32::from(y) * (1.0 - t);
        // Clamped to the range of u8, so the cast loses nothing.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            v.round().clamp(0.0, 255.0) as u8
        }
    };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn level_style(intensity: f32) -> Style {
    if intensity < 0.2 {
        Style::default().add_modifier(Modifier::DIM)
    } else if intensity < 0.6 {
        Style::default()
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    }
}

fn style_at(dist: f32, truecolor: bool) -> Style {
    let t = if dist <= BAND_HALF_WIDTH {
        f32::midpoint(1.0, (std::f32::consts::PI * (dist / BAND_HALF_WIDTH)).cos())
    } else {
        0.0
    };
    if truecolor {
        let (r, g, b) = blend((255, 255, 255), (128, 128, 128), t.clamp(0.0, 1.0) * 0.9);
        Style::default()
            .fg(Color::Rgb(r, g, b))
            .add_modifier(Modifier::BOLD)
    } else {
        level_style(t)
    }
}

/// `text` with a bright band that sweeps over it, `now_ms` into the animation.
#[must_use]
pub fn shimmer_spans(text: &str, now_ms: u64, truecolor: bool) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let period = chars.len() + PADDING * 2;
    let sweep = usize::try_from(now_ms % SWEEP_MS).unwrap_or(0);
    let pos = sweep * period / usize::try_from(SWEEP_MS).unwrap_or(1);
    chars
        .iter()
        .enumerate()
        .map(|(i, ch)| {
            #[allow(clippy::cast_precision_loss)]
            let dist = ((i + PADDING) as f32 - pos as f32).abs();
            Span::styled(ch.to_string(), style_at(dist, truecolor))
        })
        .collect()
}

/// The dot of the running phase: shimmering with true colour, else blinking between `•` and
/// a dim `◦`.
#[must_use]
pub fn animated_dot(now_ms: u64, truecolor: bool) -> Span<'static> {
    if truecolor {
        shimmer_spans("\u{2022}", now_ms, true)
            .into_iter()
            .next()
            .unwrap_or_else(|| Span::raw("\u{2022}"))
    } else if (now_ms / BLINK_MS).is_multiple_of(2) {
        Span::raw("\u{2022}")
    } else {
        Span::styled("\u{25e6}", Style::default().add_modifier(Modifier::DIM))
    }
}

/// The dot when motion is reduced.
#[must_use]
pub fn static_dot() -> Span<'static> {
    Span::styled("\u{2022}", Style::default().add_modifier(Modifier::DIM))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_moves_with_time() {
        let a = shimmer_spans("abcdefghij", 0, false);
        let b = shimmer_spans("abcdefghij", 1_000, false);
        assert_eq!(a.len(), 10);
        let text: String = a.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "abcdefghij");
        assert_ne!(
            a.iter().map(|s| s.style).collect::<Vec<_>>(),
            b.iter().map(|s| s.style).collect::<Vec<_>>()
        );
    }

    #[test]
    fn dot_blinks_without_true_colour() {
        assert_eq!(animated_dot(0, false).content, "\u{2022}");
        assert_eq!(animated_dot(700, false).content, "\u{25e6}");
        assert_eq!(animated_dot(1_300, false).content, "\u{2022}");
    }

    #[test]
    fn empty_text_has_no_spans() {
        assert_eq!(shimmer_spans("", 5, true), Vec::<Span<'static>>::new());
    }

    #[test]
    fn true_colour_comes_from_colorterm() {
        assert!(truecolor_from(Some("truecolor")));
        assert!(!truecolor_from(Some("")));
        assert!(!truecolor_from(None));
    }
}
