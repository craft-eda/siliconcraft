//! The point of the flow `optimize` is at, read from the state of the design: the facts of the
//! clock tree, the global route and the legality of the placement. The choice is a pure function
//! of those facts ([`choose`]) so that each point of the flow has a test of its own; reading the
//! facts from the design is [`tree_state`] and [`routed`], and the legality probe of
//! `sc_opt::pass_placer::design_is_legal`, which costs one model build and runs only when the
//! answer decides something.

use craft_api::diag::Diagnostic;
use craft_db::Design;
use sc_ctree::ClockTreeRecord;
use sc_opt::codes::{STAGE_ROUTED, STAGE_TREE_STALE};

use crate::optimize::Stage;

/// What the design says about its clock tree. The timer takes `timing.clocks = auto` as
/// propagated for any record (`sc_timing::knobs::clocks_for`), so the stage does the same
/// when `phases` are given and only the choice of a preset tells a stale record from a live one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TreeState {
    /// No record: the clock tree is not built.
    None,
    /// A record that matches the netlist and the placement.
    Live,
    /// A record that a placement step dropped (`CTR0102`).
    Stale,
}

/// The tree state of `design`.
pub(crate) fn tree_state(design: &Design) -> TreeState {
    match ClockTreeRecord::of(design) {
        None => TreeState::None,
        Some(r) if r.is_live() => TreeState::Live,
        Some(_) => TreeState::Stale,
    }
}

/// Whether the design has a global route (the extension `groute`, which every command that
/// changes a cell or a net drops).
pub(crate) fn routed(design: &Design) -> bool {
    design.extensions.contains_key("groute")
}

/// The stage of the point of the flow the design is at, and the facts that say so for the note.
/// `legal` is asked only when the answer decides: a design with a live tree is `post_cts`
/// whether its placement is legal or not.
///
/// # Errors
/// `OPT0304` for a design with a global route, `OPT0305` for one whose clock tree is not live.
/// A coarse placement and the last global placement have the same state: the choice is
/// `placed`, and `coarse` is a stage that is named.
pub(crate) fn choose(
    tree: TreeState,
    routed: bool,
    legal: impl FnOnce() -> Result<bool, Diagnostic>,
) -> Result<(Stage, &'static str), Diagnostic> {
    if routed {
        return Err(Diagnostic::new(
            STAGE_ROUTED,
            "the design has a global route and no `stage` is given: the phases would drop the route; name `stage` to run them anyway, or repair the routed design with `route.repair_setup`",
        ));
    }
    match tree {
        TreeState::Stale => Err(Diagnostic::new(
            STAGE_TREE_STALE,
            "the clock tree of the design is not live (a placement step moved cells after it was built) and no `stage` is given: build the clock tree again, or name `stage`",
        )),
        TreeState::Live => Ok((Stage::PostCts, "the clock tree is built")),
        TreeState::None if legal()? => {
            Ok((Stage::Legal, "no clock tree, and the placement is legal"))
        }
        TreeState::None => Ok((
            Stage::Placed,
            "no clock tree, and the placement is not legal",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(tree: TreeState, routed: bool, legal: bool) -> Result<Stage, Diagnostic> {
        choose(tree, routed, || Ok(legal)).map(|(s, _)| s)
    }

    #[test]
    fn each_point_of_the_flow_has_its_stage() {
        // The global placement, the legal placement, the clock tree.
        assert_eq!(pick(TreeState::None, false, false).unwrap(), Stage::Placed);
        assert_eq!(pick(TreeState::None, false, true).unwrap(), Stage::Legal);
        assert_eq!(pick(TreeState::Live, false, true).unwrap(), Stage::PostCts);
        // A tree decides with no placement check: an illegal placement is still after the tree.
        assert_eq!(pick(TreeState::Live, false, false).unwrap(), Stage::PostCts);
        let never = choose(TreeState::Live, false, || panic!("asked for the legality"));
        assert_eq!(never.unwrap().0, Stage::PostCts);
    }

    #[test]
    fn the_facts_that_do_not_tell_a_stage_are_refused() {
        let e = pick(TreeState::Live, true, true).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0304");
        assert!(e.message.contains("global route"), "{}", e.message);
        let e = pick(TreeState::Stale, false, true).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0305");
        assert!(e.message.contains("not live"), "{}", e.message);
    }

    #[test]
    fn the_legality_check_errors_come_through() {
        let e = choose(TreeState::None, false, || {
            Err(Diagnostic::new(
                sc_opt::codes::STAGE_ROUTED,
                "the model does not build",
            ))
        })
        .unwrap_err();
        assert!(e.message.contains("model"), "{}", e.message);
    }
}
