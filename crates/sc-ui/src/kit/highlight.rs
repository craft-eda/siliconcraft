//! Text with the characters of a match marked: the label of a search result. The marked
//! characters are drawn in the strong text colour and underlined, the rest in the normal colour;
//! the colours are those of the active visuals, so the kit holds no colour of its own.

use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, Stroke, TextStyle, Ui};

/// The layout of `text` with the characters at `positions` (character indices, any order)
/// marked, followed by `rest` in the weak text colour.
#[must_use]
pub fn matched_text(ui: &Ui, text: &str, positions: &[u32], rest: &str) -> LayoutJob {
    let font: FontId = TextStyle::Button.resolve(ui.style());
    let normal = TextFormat::simple(font.clone(), ui.visuals().text_color());
    let hit_colour = ui.visuals().strong_text_color();
    let hit = TextFormat {
        underline: Stroke::new(1.0, hit_colour),
        ..TextFormat::simple(font.clone(), hit_colour)
    };
    let mut job = LayoutJob::default();
    let mut run = String::new();
    let mut run_hit = false;
    for (i, c) in text.chars().enumerate() {
        let is_hit = u32::try_from(i).is_ok_and(|i| positions.contains(&i));
        if is_hit != run_hit && !run.is_empty() {
            let fmt = if run_hit { &hit } else { &normal };
            job.append(&run, 0.0, fmt.clone());
            run.clear();
        }
        run_hit = is_hit;
        run.push(c);
    }
    if !run.is_empty() {
        job.append(&run, 0.0, if run_hit { hit } else { normal });
    }
    if !rest.is_empty() {
        job.append(
            rest,
            0.0,
            TextFormat::simple(font, ui.visuals().weak_text_color()),
        );
    }
    job
}

/// The characters of `text` that a layout built by [`matched_text`] marks, in order: for tests.
#[must_use]
pub fn marked(job: &LayoutJob, text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for s in &job.sections {
        let n = job.text[s.byte_range.start.0..s.byte_range.end.0]
            .chars()
            .count();
        if s.format.underline != Stroke::NONE {
            out.extend(text.chars().skip(at).take(n));
        }
        at += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(text: &str, positions: &[u32], rest: &str) -> (LayoutJob, String) {
        let ctx = egui::Context::default();
        let mut out = None;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            out = Some(matched_text(ui, text, positions, rest));
        });
        full.textures_delta.clear();
        let job = out.unwrap();
        let m = marked(&job, text);
        (job, m)
    }

    #[test]
    fn the_matched_characters_are_marked_and_the_rest_is_not() {
        let (j, m) = job("u_lsu/wb_q", &[2, 3, 4, 6, 7], "  (instance)");
        assert_eq!(m, "lsuwb");
        assert_eq!(j.text, "u_lsu/wb_q  (instance)");
        // No position: nothing is marked. Positions past the end are ignored.
        assert_eq!(job("abc", &[], "").1, "");
        assert_eq!(job("abc", &[1, 9], "").1, "b");
    }

    #[test]
    fn the_text_of_a_multi_byte_name_is_marked_by_characters() {
        assert_eq!(job("aüb", &[1], "").1, "ü");
    }
}
