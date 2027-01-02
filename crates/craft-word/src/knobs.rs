//! The knobs of the Word IR.

craft_api::knobs! {
    /// Knobs of the Word IR and its verifier.
    pub struct WordKnobs in "word" {
        /// The conflict budget of one one-hot proof: a prover gives up (and the select is
        /// assumed one-hot) after this many conflicts.
        onehot_conflicts: i64 = 1000, range(0, i64::MAX), proposed, experimental, semantic;
    }
}
