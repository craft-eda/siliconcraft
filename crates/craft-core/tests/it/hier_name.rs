//! Tests of `craft_core::hier_name`. The property tests take their seed from
//! `PROPTEST_RNG_SEED`, which `cargo xtask ci` fixes.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::hier_name::{
    Form, HierPath, Seg, SegError, parse, pin, scope_prefix_parts, scopes, seg, split, split_leaf,
    split_pin,
};
use proptest::prelude::*;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

fn hash_of(p: &HierPath) -> u64 {
    let mut h = DefaultHasher::new();
    p.hash(&mut h);
    h.finish()
}

fn flat(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

/// Segment text without `/` and without the separator of the form under test.
fn seg_text(avoid: char) -> impl Strategy<Value = String> {
    proptest::collection::vec(
        proptest::sample::select(vec![
            'a', 'B', '0', '_', '[', ']', '\\', ' ', '$', '-', ':', '.', '/',
        ]),
        1..6,
    )
    .prop_map(move |cs| {
        cs.into_iter()
            .filter(|&c| c != '/' && c != avoid)
            .collect::<String>()
    })
    .prop_filter("non-empty", |s| !s.is_empty())
}

fn path_of(segs: &[String]) -> HierPath {
    let mut p = HierPath::root();
    for s in segs {
        p = p.join(seg(s).unwrap());
    }
    p
}

proptest! {
    #[test]
    fn round_trip_flat(segs in proptest::collection::vec(seg_text('/'), 0..6)) {
        let p = path_of(&segs);
        let text = p.render(Form::Flat).unwrap();
        prop_assert_eq!(HierPath::parse(Form::Flat, &text).unwrap(), p);
    }

    #[test]
    fn round_trip_sdc(
        sep in proptest::sample::select(vec!['.', '|', ':', '/']),
        segs in proptest::collection::vec(seg_text('.'), 0..6),
    ) {
        let segs: Vec<String> = segs.into_iter().map(|s| s.replace(sep, "_")).collect();
        let p = path_of(&segs);
        let text = p.render(Form::Sdc(sep)).unwrap();
        prop_assert_eq!(HierPath::parse(Form::Sdc(sep), &text).unwrap(), p);
    }

    #[test]
    fn parse_and_join_agree(segs in proptest::collection::vec(seg_text('/'), 0..6)) {
        let joined = path_of(&segs);
        let parsed = flat(&segs.join("/"));
        prop_assert_eq!(&parsed, &joined);
        prop_assert_eq!(hash_of(&parsed), hash_of(&joined));
    }

    #[test]
    fn order_is_by_segments(
        a in proptest::collection::vec(seg_text('/'), 0..4),
        b in proptest::collection::vec(seg_text('/'), 0..4),
    ) {
        prop_assert_eq!(path_of(&a).cmp(&path_of(&b)), a.cmp(&b));
    }
}

#[test]
fn generate_name_is_one_segment_in_flat() {
    let p = flat("g[0].u/x");
    assert_eq!(p.segments().collect::<Vec<_>>(), ["g[0].u", "x"]);
    assert_eq!(split("g[0].u/x").collect::<Vec<_>>(), ["g[0].u", "x"]);
    assert_eq!(p.render(Form::Flat).unwrap(), "g[0].u/x");
}

#[test]
fn separator_in_a_segment_is_refused_with_its_name() {
    assert_eq!(
        seg("a/b"),
        Err(SegError::Separator {
            seg: "a/b".to_string()
        })
    );
    assert_eq!(seg(""), Err(SegError::Empty));
    assert_eq!(seg("a").map(Seg::as_str), Ok("a"));
}

#[test]
fn empty_segments_are_refused_by_parse() {
    for text in ["/a", "a/", "a//b"] {
        assert_eq!(
            HierPath::parse(Form::Flat, text),
            Err(SegError::Empty),
            "{text}"
        );
    }
    assert!(HierPath::parse(Form::Flat, "").unwrap().is_root());
}

#[test]
fn sdc_dot_splits_at_dot_and_refuses_slash() {
    let p = HierPath::parse(Form::Sdc('.'), "u1.x").unwrap();
    assert_eq!(p.segments().collect::<Vec<_>>(), ["u1", "x"]);
    assert_eq!(p, flat("u1/x"));
    assert_eq!(
        HierPath::parse(Form::Sdc('.'), "u1/x"),
        Err(SegError::Separator {
            seg: "u1/x".to_string()
        })
    );
}

#[test]
fn sdc_render_refuses_a_segment_with_the_separator() {
    let p = flat("g[0].u/x");
    assert_eq!(
        p.render(Form::Sdc('.')),
        Err(SegError::Separator {
            seg: "g[0].u".to_string()
        })
    );
    assert_eq!(p.render(Form::Sdc('|')).unwrap(), "g[0].u|x");
}

#[test]
fn scopes_run_longest_prefix_first() {
    assert_eq!(
        scopes("a/b/c").collect::<Vec<_>>(),
        [("a/b", "c"), ("a", "b/c")]
    );
    assert_eq!(scopes("a").count(), 0);
    assert_eq!(
        flat("a/b/c").scopes().collect::<Vec<_>>(),
        [("a/b", "c"), ("a", "b/c")]
    );
}

#[test]
fn split_leaf_gives_scope_and_local_name() {
    assert_eq!(split_leaf("a/b/c"), (Some("a/b"), "c"));
    assert_eq!(split_leaf("c"), (None, "c"));
}

#[test]
fn pins_join_and_split_at_the_last_separator() {
    let inst = flat("g[0].u/x");
    let pin = inst.pin(seg("A").unwrap());
    assert_eq!(pin, "g[0].u/x/A");
    assert_eq!(split_pin(&pin), Some(("g[0].u/x", "A")));
    assert_eq!(split_pin("A"), None);
    assert_eq!(HierPath::split_pin(&pin), Some((inst, "A")));
}

#[test]
fn display_is_lossy_and_write_only() {
    assert_eq!(flat("g[0].u/x").display(), "g[0].u.x");
    assert_eq!(flat("a/b").display(), "a.b");
    assert_eq!(HierPath::root().display(), "");
}

#[test]
fn as_flat_is_the_text() {
    assert_eq!(flat("a/b").as_flat(), "a/b");
    assert_eq!(flat("a/b").render(Form::Flat).unwrap(), "a/b");
    assert_eq!(HierPath::root().as_flat(), "");
}

#[test]
fn order_is_by_segments_not_text() {
    assert!(flat("a/b") < flat("a-"));
    assert!("a/b" > "a-");
    assert!(flat("a") < flat("a/b"));
}

#[test]
fn free_parse_borrows_segments() {
    assert_eq!(parse(Form::Flat, "g[0].u/x").unwrap(), ["g[0].u", "x"]);
    assert_eq!(parse(Form::Sdc('.'), "u1.x").unwrap(), ["u1", "x"]);
    assert_eq!(parse(Form::Flat, "").unwrap().len(), 0);
    assert_eq!(parse(Form::Flat, "a//b"), Err(SegError::Empty));
    assert_eq!(
        parse(Form::Sdc('.'), "a/b"),
        Err(SegError::Separator {
            seg: "a/b".to_string()
        })
    );
}

#[test]
fn path_split_leaf() {
    assert_eq!(flat("a/b/c").split_leaf(), Some((flat("a/b"), "c")));
    assert_eq!(flat("c").split_leaf(), Some((HierPath::root(), "c")));
    assert_eq!(HierPath::root().split_leaf(), None);
}

#[test]
fn join_on_root() {
    assert_eq!(HierPath::root().join(seg("a").unwrap()), flat("a"));
    assert_eq!(flat("a").join(seg("b").unwrap()), flat("a/b"));
}

#[test]
fn split_pin_refuses_bad_instance_or_pin() {
    for text in ["/A", "a//A", "a/", "A", ""] {
        assert_eq!(HierPath::split_pin(text), None, "{text}");
    }
}

#[test]
fn pin_of_root_does_not_round_trip() {
    let mut out = String::new();
    pin(&mut out, "", seg("A").unwrap());
    assert_eq!(out, "A");
    assert_eq!(split_pin(&out), None);
    assert_eq!(HierPath::root().pin(seg("A").unwrap()), "A");
    let mut out = String::new();
    pin(&mut out, "a/b", seg("A").unwrap());
    assert_eq!(out, "a/b/A");
}

#[test]
fn free_helpers_on_bad_text_are_unchecked() {
    assert_eq!(split("a//b").collect::<Vec<_>>(), ["a", "", "b"]);
    assert_eq!(split_leaf("a/"), (Some("a"), ""));
    assert_eq!(split_pin("/A"), Some(("", "A")));
    assert_eq!(split_pin("a/"), Some(("a", "")));
    assert_eq!(
        scopes("a//b").collect::<Vec<_>>(),
        [("a/", "b"), ("a", "/b")]
    );
}

#[test]
fn an_object_name_is_the_path_the_separator_and_the_local_name() {
    assert_eq!(flat("g[0].u/v").object("x"), "g[0].u/v/x");
    assert_eq!(HierPath::root().object("x"), "x");
    assert_eq!(HierPath::root().object("a/b"), "a/b");
    assert_eq!(flat("u").object_parts("x").concat(), "u/x");
    assert_eq!(flat("u").object_parts("x"), ["u", "/", "x"]);
    assert_eq!(HierPath::root().object_parts("x"), ["", "", "x"]);
}

#[test]
fn a_scope_prefix_ends_in_the_separator() {
    assert_eq!(scope_prefix_parts("", "u1").concat(), "u1/");
    assert_eq!(scope_prefix_parts("u1/", "g[0].u").concat(), "u1/g[0].u/");
}

#[test]
fn respell_moves_text_between_forms_without_checking_pieces() {
    use craft_core::hier_name::respell;
    assert_eq!(
        respell(Form::Sdc('.'), Form::Flat, "g[0].u.x*"),
        "g[0]/u/x*"
    );
    assert_eq!(respell(Form::Flat, Form::Sdc('|'), "a/b"), "a|b");
    // Empty pieces and wildcards pass through: the text may be a pattern.
    assert_eq!(respell(Form::Sdc('.'), Form::Flat, ".a..b."), "/a//b/");
    assert_eq!(respell(Form::Flat, Form::Flat, "a/b"), "a/b");
    assert_eq!(respell(Form::Sdc('.'), Form::Flat, ""), "");
}

#[test]
fn pattern_below_puts_a_path_before_a_relative_pattern() {
    assert_eq!(flat("u1/u2").pattern_below("r*"), "u1/u2/r*");
    assert_eq!(HierPath::root().pattern_below("r"), "r");
    assert_eq!(flat("a").pattern_below("/b"), "a//b");
}

#[test]
fn separator_helpers_see_the_flat_separator_only() {
    use craft_core::hier_name::{has_sep, is_sep, starts_with_sep};
    assert!(is_sep('/') && !is_sep('.'));
    assert!(has_sep("a/b") && !has_sep("a.b"));
    assert!(starts_with_sep("/a") && !starts_with_sep("a/"));
}

#[test]
fn concat_joins_the_segments_of_both_paths() {
    let a = flat("u1/u2");
    let b = flat("g[0].x/c");
    assert_eq!(a.concat(&b), flat("u1/u2/g[0].x/c"));
    assert_eq!(a.concat(&HierPath::root()), a);
    assert_eq!(HierPath::root().concat(&b), b);
    assert!(HierPath::root().concat(&HierPath::root()).is_root());
}

#[test]
fn default_path_is_the_root() {
    assert_eq!(HierPath::default(), HierPath::root());
    assert_eq!(HierPath::default().render(Form::Flat).unwrap(), "");
}

#[test]
fn an_escaped_scope_or_leaf_is_one_segment() {
    // `split_leaf` of a flat name gives text that `seg` takes, so naming never falls back to bare.
    let name = r"gen_sram\[0\]/u\[1\]/g\[2\]";
    let (scope, leaf) = split_leaf(name);
    assert_eq!(leaf, r"g\[2\]");
    assert!(seg(leaf).is_ok());
    let p = HierPath::parse(Form::Flat, scope.unwrap()).unwrap();
    assert_eq!(
        p.segments().collect::<Vec<_>>(),
        [r"gen_sram\[0\]", r"u\[1\]"]
    );
    assert_eq!(p.object(leaf), name);
    assert_eq!(p.join(seg(leaf).unwrap()).as_flat(), name);
}

#[test]
fn below_is_the_scope_test_of_whole_segments() {
    use craft_core::hier_name::below;
    assert_eq!(below("", "a/b"), Some("a/b"));
    assert_eq!(below("a", "a"), Some(""));
    assert_eq!(below("a", "a/b/c"), Some("b/c"));
    assert_eq!(below("a/b", "a/bc"), None);
    assert_eq!(below("a/b", "a"), None);
    assert_eq!(below("a", "b/a"), None);
    // A trailing separator is an empty segment below the scope.
    assert_eq!(below("a", "a/"), Some(""));
    assert_eq!(below("a/", "a/b"), None);
}

#[test]
fn text_helpers_join_and_split_at_the_separator() {
    use craft_core::hier_name::{SEP, join, object, prefix_of, push_join, rooted, scope_prefix};
    assert_eq!(SEP, '/');
    assert_eq!(join(["a", "b", "c"]), "a/b/c");
    assert_eq!(join(["", "a"]), "/a");
    assert_eq!(join([]), "");
    let mut out = String::new();
    push_join(&mut out);
    assert_eq!(out, "");
    out.push('a');
    push_join(&mut out);
    assert_eq!(out, "a/");
    assert_eq!(object("", "x"), "x");
    assert_eq!(object("a/b", "x"), "a/b/x");
    assert_eq!(rooted("a/b"), "/a/b");
    assert_eq!(rooted(""), "/");
    assert_eq!(prefix_of("a/b"), "a/b/");
    assert_eq!(prefix_of(""), "/");
    assert_eq!(scope_prefix("a/", "b"), "a/b/");
    assert_eq!(scope_prefix("", "b"), "b/");
}

/// The top occurrence has the empty path: the golden side names it that way, and it parses back
/// to the root.
#[test]
fn the_empty_flat_text_is_the_root_path() {
    let root = HierPath::parse(Form::Flat, "").unwrap();
    assert_eq!(root, HierPath::root());
    assert_eq!(root.as_flat(), "");
}

#[test]
fn port_pin_is_the_text_of_a_boundary_pin() {
    use craft_core::hier_name::port_pin;
    assert_eq!(port_pin("u/d", "clk_o", None::<i32>), "u/d/clk_o");
    assert_eq!(port_pin("u/d", "q", Some(3_u32)), "u/d/q[3]");
    assert_eq!(port_pin("", "q", Some(0_i32)), "q[0]");
    assert_eq!(port_pin("", "a", None::<i32>), "a");
}
