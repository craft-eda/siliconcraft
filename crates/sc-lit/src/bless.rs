//! Blessing: the `CHECK` lines of an output.

use crate::case::directive;

/// The text of a case with its `CHECK` lines replaced by the lines of `output`: a `CHECK:` for
/// the first line, a `CHECK-NEXT:` for each next one. The other lines stay as they are. The
/// result is for review: a blessed line is never accepted unseen.
#[must_use]
pub fn bless(case: &str, output: &str) -> String {
    let mut out = String::new();
    for l in case.lines() {
        if directive(l).is_some_and(|(kw, _)| kw.starts_with("CHECK")) {
            continue;
        }
        out.push_str(l);
        out.push('\n');
    }
    for (i, l) in output.lines().enumerate() {
        out.push_str(if i == 0 {
            "# CHECK: "
        } else {
            "# CHECK-NEXT: "
        });
        out.push_str(l);
        out.push('\n');
    }
    out
}
