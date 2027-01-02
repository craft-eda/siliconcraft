//! The knobs of the self-checks. `sc-app` registers them (`sc-cmd-synth` and `sc-cmd-timing` read them); the stage `lower` reads `sim_words`,
//! The stage `map` and `synth.check` read all.

craft_api::knobs! {
    /// Knobs of the simulation and SAT self-checks.
    pub struct CheckKnobs in "check" {
        /// The number of 64-pattern words that simulation runs before SAT is asked. More
        /// words separate more false candidates before they cost a SAT call.
        sim_words: i64 = 16, range(1, 65_536), proposed, experimental, semantic;
        /// The conflicts that the read-back check of the stage `map` and `synth.check` may spend,
        /// per module, on outputs that the first query leaves undecided: they are asked again
        /// in rounds, with the budget of a solver call doubled in each round, by both checks of
        /// the module together. 0 turns the escalation off. The other conflicts of a module are
        /// the reduction and the sweep: at most 16 calls per node of `sat.inproc_conflicts`
        /// each, in each of the two checks, so the total is linear in the size of the module
        /// with that constant, plus this allowance. The final adder of each counter tree of the
        /// golden side of `synth.check` is proved with the same rule, with this allowance for
        /// each tree (not shared across trees), so the conflicts of the tree proofs are at most
        /// the number of trees times this allowance, and only a tree that the first call does
        /// not decide uses more than one call.
        escalation_conflicts: i64 = 4_194_304, range(0, 1_000_000_000_000), proposed, experimental, semantic;
        /// Whether the read-back check of the stage `map` and `synth.check` first reduces the
        /// circuit the netlist is compared with (equal gates of the classes that the netlist
        /// meets merged) and matches a node of the netlist to a node of it by its function over
        /// merged points (truth tables over at most 6 points), before SAT.
        local_match: bool = true, any, proposed, experimental, semantic;
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobValue, Knobs};

    use super::*;

    #[test]
    fn knob_default_matches_design_page() {
        let defs = CheckKnobs::defs();
        assert_eq!(defs.len(), 3);
        assert_eq!(defs[0].name, "check.sim_words");
        assert_eq!(defs[0].default, KnobValue::Int(16));
        assert_eq!(defs[0].class, KnobClass::Semantic);
        assert_eq!(CheckKnobs::default().sim_words, 16);
        assert_eq!(defs[1].name, "check.escalation_conflicts");
        assert_eq!(defs[1].default, KnobValue::Int(4_194_304));
        assert_eq!(defs[1].class, KnobClass::Semantic);
        assert_eq!(defs[2].name, "check.local_match");
        assert_eq!(defs[2].default, KnobValue::Bool(true));
        assert_eq!(defs[2].class, KnobClass::Semantic);
    }
}
