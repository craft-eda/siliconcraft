//! The registered passes against the table of pass names (`sc_pass::names`): the id is in the
//! table and the Rust type is the `UpperCamelCase` form of the id.

use sc_pass::names::{banned_spelling, camel, is_pass_name, is_snake};
use sc_synth::{
    Canonicalize, ClockGating, Dce, FfExtract, Gvn, ResourceShare, Scorr, SeqConstprop, WidthReduce,
};

/// The id of a pass and the last segment of the name of its type.
fn row<T>(id: &'static str) -> (&'static str, String) {
    let full = std::any::type_name::<T>();
    let bare = full.split('<').next().unwrap_or(full);
    (id, bare.rsplit("::").next().unwrap_or(bare).to_owned())
}

fn registered() -> Vec<(&'static str, String)> {
    vec![
        row::<FfExtract>(FfExtract::META.name),
        row::<WidthReduce>(WidthReduce::META.name),
        row::<Gvn>(Gvn::META.name),
        row::<Canonicalize>(Canonicalize::META.name),
        row::<ResourceShare>(ResourceShare::META.name),
        row::<SeqConstprop>(SeqConstprop::META.name),
        row::<Scorr>(Scorr::META.name),
        row::<Dce>(Dce::META.name),
        row::<ClockGating<'static>>(ClockGating::META.name),
    ]
}

#[test]
fn every_registered_pass_is_in_the_table_in_us_snake_case() {
    for (id, _) in registered() {
        assert!(is_pass_name(id), "`{id}` is not in the table of pass names");
        assert!(is_snake(id), "`{id}` is not lower snake case");
        assert_eq!(banned_spelling(id), None, "`{id}` is not US spelling");
    }
}

#[test]
fn the_type_of_a_pass_is_the_camel_form_of_its_id() {
    for (id, ty) in registered() {
        assert_eq!(ty, camel(id), "the type of pass `{id}`");
    }
}

#[test]
fn the_ids_of_the_passes_are_the_expected_ones() {
    let ids: Vec<&str> = registered().into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        ids,
        [
            "ff_extract",
            "width_reduce",
            "gvn",
            "canonicalize",
            "resource_share",
            "seq_constprop",
            "scorr",
            "dce",
            "clock_gating"
        ]
    );
}
