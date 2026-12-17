//! One shortening of hierarchical names for a width, shared by the terminal and the viewer.

/// The fewest characters of a leaf that are worth showing after the ellipsis.
pub const MIN_TAIL: usize = 4;

/// Shortens `name` so that `measure` of the result is at most `width` (the ellipsis alone may be
/// wider than a very small width).
///
/// The leaf is the text after the last `/` or `.`. The whole name is kept when it fits. Else
/// the leaf stays whole behind as much of the start as fits, with the separator after the
/// ellipsis (`cva6_lsu_…/gen_banks`). Else the end of the leaf follows the ellipsis, if at
/// least `MIN_TAIL` characters of it fit. Else the result is the ellipsis alone. Each search
/// is binary, so `measure` runs a logarithmic number of times.
pub fn fit_name(name: &str, width: f32, measure: &dyn Fn(&str) -> f32) -> String {
    if measure(name) <= width {
        return name.to_owned();
    }
    let fits = |s: &str| measure(s) <= width;
    let sep = name.rfind(|c| crate::hier_name::is_sep(c) || c == '.');
    if let Some(sep) = sep {
        let (prefix, rest) = name.split_at(sep);
        let starts: Vec<usize> = prefix.char_indices().map(|(at, _)| at).collect();
        let with_cut = |n: usize| {
            let end = starts.get(n).copied().unwrap_or(prefix.len());
            format!("{}…{rest}", &prefix[..end])
        };
        if fits(&with_cut(0)) {
            // The start of `lo` characters fits, the one of `hi` does not.
            let (mut lo, mut hi) = (0, starts.len());
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if fits(&with_cut(mid)) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return with_cut(lo);
        }
    }
    let leaf = &name[sep.map_or(0, |at| at + 1)..];
    let starts: Vec<usize> = leaf.char_indices().map(|(at, _)| at).collect();
    let with_tail = |k: usize| format!("…{}", &leaf[starts[starts.len() - k]..]);
    // The end of `lo` characters fits (0 is the bare ellipsis), the one of `hi` does not.
    let (mut lo, mut hi) = (0, starts.len() + 1);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(&with_tail(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    if lo >= MIN_TAIL {
        with_tail(lo)
    } else {
        "…".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[allow(clippy::cast_precision_loss)]
    fn chars(s: &str) -> f32 {
        s.chars().count() as f32
    }

    #[test]
    fn fits_unchanged() {
        assert_eq!(fit_name("a/b", 10.0, &chars), "a/b");
    }

    #[test]
    fn keeps_leaf_and_start() {
        assert_eq!(
            fit_name("cva6_lsu_wrap/i_dcache/gen_banks", 20.0, &chars),
            "cva6_lsu_\u{2026}/gen_banks"
        );
    }

    #[test]
    fn leaf_alone_too_long_keeps_its_end() {
        assert_eq!(
            fit_name("top/reg_file_bank_0017", 8.0, &chars),
            "\u{2026}nk_0017"
        );
    }

    #[test]
    fn under_min_tail_is_ellipsis() {
        assert_eq!(fit_name("top/abcdefgh", 4.0, &chars), "\u{2026}");
    }

    #[test]
    fn measures_a_logarithmic_number_of_times() {
        let name = format!("{}/leaf", "x".repeat(500));
        let calls = std::cell::Cell::new(0);
        let measure = |s: &str| {
            calls.set(calls.get() + 1);
            chars(s)
        };
        let _ = fit_name(&name, 100.0, &measure);
        assert!(calls.get() <= 20, "{} calls", calls.get());
    }

    proptest! {
        // Runs with the fixed seed of `cargo xtask ci` (`PROPTEST_RNG_SEED`).
        #[test]
        fn result_fits_or_is_the_ellipsis(name in "[a-z_/.\u{e9}]{0,60}", width in 1.0f32..80.0) {
            let got = fit_name(&name, width, &chars);
            let fits = chars(&got) <= width || got == "\u{2026}";
            prop_assert!(fits);
            if chars(&name) <= width {
                prop_assert_eq!(&got, &name);
            } else {
                let sep = name.rfind(['/', '.']);
                let rest = sep.map_or("", |at| &name[at..]);
                if !rest.is_empty() && chars(&format!("…{rest}")) <= width {
                    prop_assert!(got.ends_with(rest), "{got}");
                } else if got != "…" {
                    let leaf = &name[sep.map_or(0, |at| at + 1)..];
                    let tail = got.strip_prefix('…').unwrap_or("");
                    prop_assert!(got.starts_with('…'), "{got}");
                    prop_assert!(tail.chars().count() >= MIN_TAIL, "{got}");
                    prop_assert!(leaf.ends_with(tail), "{got}");
                }
            }
        }
    }
}
