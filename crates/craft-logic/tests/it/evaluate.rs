//! `evaluate` of the node ports reads the network through `&S` and keeps its state in the
//! scratch. One scratch reused over all the roots of a network gives what a fresh scratch for each
//! root gives (so a label, a mark or a count left by one root changes no later decision), and
//! `revalidate` measures a candidate again on the network as it is now.

use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::rewrite_inputs;
use craft_logic::prelude::*;
use craft_logic::{LocalLit, refactor, resub, rwr};

fn nets() -> Vec<IncAig> {
    rewrite_inputs()
        .iter()
        .take(12)
        .filter_map(|(_, a)| {
            let mut n = from_aig(a).ok()?;
            n.cleanup();
            n.start_reverse_levels();
            Some(n)
        })
        .collect()
}

/// The three tests of a port: the reused scratch equals a fresh one for each root; with no change
/// in between `revalidate` gives the gain of the candidate; after an edit that kills a node the
/// candidate reads it gives `None`.
macro_rules! port {
    ($reuse:ident, $same:ident, $dead:ident, $port:ident, $params:expr, $new:expr) => {
        #[test]
        fn $reuse() {
            let mut found = 0;
            for net in nets() {
                let p = $params;
                let mut shared = $new(&net);
                for id in 0..net.num_ids() {
                    let a = $port::evaluate(&net, id, p, &mut shared);
                    let b = $port::evaluate(&net, id, p, &mut $new(&net));
                    assert_eq!(format!("{a:?}"), format!("{b:?}"), "node {id}");
                    found += usize::from(a.is_some());
                }
            }
            assert!(found > 0, "no candidate: the test would pass on nothing");
        }

        #[test]
        fn $same() {
            let mut found = 0;
            for net in nets() {
                let p = $params;
                let mut scratch = $new(&net);
                for id in 0..net.num_ids() {
                    let Some(c) = $port::evaluate(&net, id, p, &mut scratch) else {
                        continue;
                    };
                    let again = $port::revalidate(&net, &c, &mut $new(&net));
                    assert_eq!(again, Some(c.gain), "node {id}");
                    found += 1;
                }
            }
            assert!(found > 0, "no candidate: the test would pass on nothing");
        }

        #[test]
        fn $dead() {
            let mut tried = 0;
            for net in nets() {
                let p = $params;
                let mut scratch = $new(&net);
                for id in 0..net.num_ids() {
                    let Some(c) = $port::evaluate(&net, id, p, &mut scratch) else {
                        continue;
                    };
                    let Some(&leaf) = c.support().iter().find(|&&s| net.is_and(s) && s != id)
                    else {
                        continue;
                    };
                    let mut edited = net.clone();
                    edited.replace(leaf, LocalLit::FALSE, false);
                    assert!(!edited.is_live(leaf), "the edit kills the leaf {leaf}");
                    assert_eq!(
                        $port::revalidate(&edited, &c, &mut $new(&edited)),
                        None,
                        "node {id}, leaf {leaf}"
                    );
                    tried += 1;
                    if tried >= 20 {
                        return;
                    }
                }
            }
            assert!(tried > 0, "no candidate with a leaf that is a gate");
        }
    };
}

port!(
    rewrite_reused_scratch_equals_a_fresh_one,
    rewrite_revalidate_gives_the_same_gain,
    rewrite_revalidate_is_none_after_a_leaf_dies,
    rwr,
    rwr::RewriteParams {
        use_zeros: true,
        ..rwr::RewriteParams::default()
    },
    |n: &IncAig| rwr::Scratch::new(n)
);

port!(
    refactor_reused_scratch_equals_a_fresh_one,
    refactor_revalidate_gives_the_same_gain,
    refactor_revalidate_is_none_after_a_leaf_dies,
    refactor,
    refactor::RefactorParams {
        min_saved: 0,
        use_zeros: true,
        ..refactor::RefactorParams::default()
    },
    |_: &IncAig| refactor::Scratch::new()
);

port!(
    resub_reused_scratch_equals_a_fresh_one,
    resub_revalidate_gives_the_same_gain,
    resub_revalidate_is_none_after_a_leaf_dies,
    resub,
    resub::ResubParams::default(),
    |_: &IncAig| resub::Scratch::new()
);
