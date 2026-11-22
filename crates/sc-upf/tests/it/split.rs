//! The splitter follows the rules of Tcl for where a top-level command ends.

use sc_upf::split::commands;

fn split(text: &str) -> Vec<(&str, u32)> {
    commands(text)
        .map(|c| (&text[c.start..c.end], c.line))
        .collect()
}

#[test]
fn newlines_and_semicolons_end_commands() {
    assert_eq!(
        split("a b\nc d; e f\n\n  g\n"),
        [("a b", 1), ("c d", 2), ("e f", 2), ("g", 4)]
    );
    assert_eq!(split(""), []);
    assert_eq!(split("\n\n;;\n"), []);
    assert_eq!(split("a\r\nb\r\n"), [("a", 1), ("b", 2)]);
}

#[test]
fn braces_quotes_and_brackets_hold_newlines_and_semicolons() {
    assert_eq!(split("a {b\nc; d} e\nf"), [("a {b\nc; d} e", 1), ("f", 3)]);
    assert_eq!(
        split("a \"b\nc; d\" e\nf"),
        [("a \"b\nc; d\" e", 1), ("f", 3)]
    );
    assert_eq!(split("a [b\nc; d] e\nf"), [("a [b\nc; d] e", 1), ("f", 3)]);
    // Nested groups and a quote inside brackets.
    assert_eq!(
        split("a [b {c\n} \"d\ne\"]\nf"),
        [("a [b {c\n} \"d\ne\"]", 1), ("f", 4)]
    );
    // A bracket inside quotes; a brace inside a quoted word does not count.
    assert_eq!(split("a \"[b\nc]{\"\nd"), [("a \"[b\nc]{\"", 1), ("d", 3)]);
    // A quote or a brace in the middle of a bare word is a plain character.
    assert_eq!(split("a b\"c\nd"), [("a b\"c", 1), ("d", 2)]);
    assert_eq!(split("a b{c\nd"), [("a b{c", 1), ("d", 2)]);
    // A closing bracket outside a bracket is a plain character.
    assert_eq!(split("a ]\nb"), [("a ]", 1), ("b", 2)]);
}

#[test]
fn a_backslash_protects_the_next_character_and_joins_lines() {
    assert_eq!(split("a \\\n b\nc"), [("a \\\n b", 1), ("c", 3)]);
    assert_eq!(
        split("a {b \\} \n c}\nd"),
        [("a {b \\} \n c}", 1), ("d", 3)]
    );
    assert_eq!(
        split("a {b \\{ \n c}\nd"),
        [("a {b \\{ \n c}", 1), ("d", 3)]
    );
    assert_eq!(
        split("a \"b \\\" \n c\"\nd"),
        [("a \"b \\\" \n c\"", 1), ("d", 3)]
    );
    assert_eq!(split("a b\\;c\nd"), [("a b\\;c", 1), ("d", 2)]);
    assert_eq!(split("a\\\nb c\nd"), [("a\\\nb c", 1), ("d", 3)]);
}

#[test]
fn comments_start_only_where_a_command_could() {
    assert_eq!(split("# one\na b\n  # two\nc"), [("a b", 2), ("c", 4)]);
    // Braces and quotes in a comment do not open a group; a backslash-newline continues it.
    assert_eq!(
        split("# {\na\n# \\\nstill a comment\nb"),
        [("a", 2), ("b", 5)]
    );
    // After a `;` a `#` starts a comment; in the middle of a command it is a word.
    assert_eq!(split("a; # c\nb # d"), [("a", 1), ("b # d", 2)]);
    assert_eq!(split("a #b\nc"), [("a #b", 1), ("c", 2)]);
    // Inside a bracket a `#` at the start of a command is a comment.
    assert_eq!(
        split("a [b\n# ]\n c]\nd"),
        [("a [b\n# ]\n c]", 1), ("d", 4)]
    );
}

#[test]
fn variables_with_braces_and_indices() {
    assert_eq!(split("a ${b c}\nd"), [("a ${b c}", 1), ("d", 2)]);
    assert_eq!(split("a $b(c d)\ne"), [("a $b(c d)", 1), ("e", 2)]);
    assert_eq!(split("a $b(c\nd"), [("a $b(c", 1), ("d", 2)]);
    assert_eq!(split("a $ b\nc"), [("a $ b", 1), ("c", 2)]);
}

#[test]
fn a_group_that_is_not_closed_makes_the_rest_one_command() {
    assert_eq!(split("a\nb {c\nd\ne"), [("a", 1), ("b {c\nd\ne", 2)]);
    assert_eq!(split("a\nb \"c\nd"), [("a", 1), ("b \"c\nd", 2)]);
    assert_eq!(split("a\nb [c\nd"), [("a", 1), ("b [c\nd", 2)]);
}

#[test]
fn nesting_is_bounded() {
    let text = format!("a {}b{}\nc\n", "[".repeat(100_000), "]".repeat(100_000));
    let v = commands(&text).collect::<Vec<_>>();
    // Too deep: the rest of the file is one command and the interpreter says why.
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].end, text.len());
}

#[test]
fn offsets_and_lines_are_exact_in_multibyte_text() {
    let text = "a \u{e4}\u{e4}\nb {\u{20ac}\n}\nc";
    let v: Vec<_> = commands(text).collect();
    assert_eq!(
        v.iter()
            .map(|c| (&text[c.start..c.end], c.line))
            .collect::<Vec<_>>(),
        [("a \u{e4}\u{e4}", 1), ("b {\u{20ac}\n}", 2), ("c", 4)]
    );
}

#[test]
fn an_expansion_prefix_belongs_to_the_word_after_it() {
    assert_eq!(split("a {*}{b\nc} d\ne"), [("a {*}{b\nc} d", 1), ("e", 3)]);
    assert_eq!(split("a {*}\"b\nc\"\nd"), [("a {*}\"b\nc\"", 1), ("d", 3)]);
    // On its own, or before white space, `{*}` is a braced word.
    assert_eq!(split("a {*} b\nc"), [("a {*} b", 1), ("c", 2)]);
}

#[test]
fn unclosed_variable_forms_cost_linear_time() {
    #[allow(clippy::disallowed_methods, reason = "the test reports a time")]
    let t0 = std::time::Instant::now();
    let a = format!("a {}\nb\n", "${".repeat(200_000));
    assert_eq!(commands(&a).count(), 2);
    let b = format!("a {}\nb\n", "$x(".repeat(200_000));
    assert_eq!(commands(&b).count(), 2);
    assert!(t0.elapsed().as_secs() < 5, "{:?}", t0.elapsed());
}
