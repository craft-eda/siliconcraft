//! Axes for the time and chart parts: round steps, ticks, the mapping of a value to a position
//! and the text of a time in ns.

/// `1.284` from ps; never `-0.000`.
#[must_use]
pub fn ns(ps: f64) -> String {
    let t = format!("{:.3}", ps / 1000.0);
    if t == "-0.000" { "0.000".to_owned() } else { t }
}

/// A time in ns without trailing zeros, for an axis label: `25`, `0.5`, `-1.5`.
#[must_use]
pub fn ns_short(ps: f64) -> String {
    let t = ns(ps);
    if t.contains('.') {
        t.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        t
    }
}

/// The smallest of 1, 2 and 5 times a power of ten that gives at most `max_ticks` steps over
/// `range`; 1 when the range is not a positive number.
#[must_use]
pub fn nice_step(range: f64, max_ticks: usize) -> f64 {
    if !range.is_finite() || range <= 0.0 || max_ticks == 0 {
        return 1.0;
    }
    #[allow(clippy::cast_precision_loss, reason = "a tick count is small")]
    let raw = range / max_ticks as f64;
    let pow = 10_f64.powf(raw.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if m * pow >= raw {
            return m * pow;
        }
    }
    10.0 * pow
}

/// The multiples of `step` from 0 up to `max`.
#[must_use]
pub fn tick_positions(max: f64, step: f64) -> Vec<f64> {
    if !max.is_finite() || !step.is_finite() || step <= 0.0 || max < 0.0 {
        return vec![0.0];
    }
    let mut v = Vec::new();
    let mut i = 0.0_f64;
    while i * step <= max + step * 1e-9 && v.len() < 64 {
        v.push(i * step);
        i += 1.0;
    }
    v
}

/// The x of time `t` on an axis of `tmax` drawn from `left` to `right`, kept inside it.
#[must_use]
pub fn axis_x(t: f64, tmax: f64, left: f32, right: f32) -> f32 {
    if tmax <= 0.0 || !t.is_finite() {
        return left;
    }
    #[allow(clippy::cast_possible_truncation, reason = "a screen position")]
    let f = (t / tmax).clamp(0.0, 1.0) as f32;
    left + f * (right - left)
}

/// The separator of the thousands: a narrow no-break space.
pub const THIN: char = '\u{202F}';

/// A count with a narrow no-break space (U+202F) between the thousands, as the mock-up groups
/// numbers: `1\u{202F}207`. A value never wraps inside a number.
#[must_use]
pub fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(THIN);
        }
        out.push(ch);
    }
    out
}
