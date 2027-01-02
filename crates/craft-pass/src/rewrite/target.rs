//! The traits of the driver.

use craft_api::diag::Diagnostic;

use super::claims::Footprint;
use super::dirty::Edits;

/// What a failed round gives back: the diagnostics of the first failure, in order.
pub type Fail = Vec<Diagnostic>;

/// How the windows of a round are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Windows that share nothing: each reads only the state at the start of the round, the
    /// splices go in the order of the seeds, and a wave is `4 * threads` windows. The result
    /// does not depend on the size of a wave.
    Disjoint,
    /// Windows that may overlap, resolved by claims (see the module).
    Claims,
}

/// Where a round takes its sites from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seeding {
    /// The generator seeds every round from the whole target (the timing remap reads the slack
    /// of every gate each round).
    WholeEachRound,
    /// The first round is seeded by the generator from the whole target; each later round only
    /// from the dirty sites of the one before.
    DirtyAfterFirst,
}

/// What a replacement gains: larger is better. The unit is the generator's own (area, nodes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Gain(pub i64);

/// The order of the sites of a round under [`Layout::Claims`]: larger goes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(pub i64);

/// The names of the phases the engine opens around its parallel parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phases {
    /// Around `rewrite`.
    pub rewrite: &'static str,
    /// Around `check`.
    pub check: &'static str,
}

/// The thing that is rewritten.
pub trait Target {
    /// Where a rewrite starts: a root, a region.
    type Site: Copy + Ord + Send + Sync + std::fmt::Debug;
    /// Everything `rewrite` reads for one site, frozen at the start of the round.
    type Window: Send + Sync;
    /// What `rewrite` makes.
    type Replacement: Send + Sync;
    /// What a splice did, for the check and for the edits.
    type Spliced: Send + Sync;

    /// Serial. The windows of `sites`, which are the sites at positions `first..` of the round,
    /// aligned with `sites`; `None` leaves a site as it is. A target that edits its state only
    /// at `end_round` (a splice records, the end of the round writes) reads the state of the
    /// round start, so what the splices of this and earlier waves did does not show in a window.
    /// A target whose splices edit the live state in place (the Bit IR target: one session,
    /// no `end_round`) prepares each wave from that state as it is, so a window shows the
    /// splices of the earlier waves and not those of its own wave; it prices again in `splice`,
    /// because an earlier splice of its own wave may have changed or removed what it read.
    ///
    /// # Errors
    /// The diagnostics that end the round.
    fn prepare(
        &mut self,
        first: usize,
        sites: &[Self::Site],
    ) -> Result<Vec<Option<Self::Window>>, Fail>;

    /// Serial, in the order the driver resolves a wave: the order of the wave under
    /// [`Layout::Disjoint`], gain descending and then site under [`Layout::Claims`]. Applies `r`
    /// for window `w`. `None` leaves the window as it is (the replacement is the same, or does
    /// not pay, or what the window read is gone).
    ///
    /// # Errors
    /// The diagnostics that end the round.
    fn splice(
        &mut self,
        w: &Self::Window,
        r: Self::Replacement,
    ) -> Result<Option<Self::Spliced>, Fail>;

    /// Serial. Whether splicing `r` for `w` now would close a cycle (a path from a leaf of the
    /// replacement to the root, through what earlier splices of the round made). Asked under
    /// [`Layout::Claims`] only. The walk has a budget of the window's size: running out counts
    /// as a cycle.
    fn closes_cycle(&self, _w: &Self::Window, _r: &Self::Replacement) -> bool {
        false
    }

    /// Whether a splice edits the live state of the target (the Bit IR session), so a window
    /// made after it reads the result. Then the claims are those of a wave and a site that loses
    /// a claim is made again in a later wave of the round; else the claims are those of the
    /// round and the site is dirty in the next one.
    fn splices_in_place(&self) -> bool {
        false
    }

    /// Serial. Ends the round: the sweep of what the splices freed, the state of the next round.
    ///
    /// # Errors
    /// The diagnostics that end the round.
    fn end_round(&mut self) -> Result<(), Fail> {
        Ok(())
    }

    /// The edits of a splice, for the dirty sites of the next round: new nodes, rewired readers
    /// and nodes whose reference count fell. Called with [`Seeding::DirtyAfterFirst`] only.
    fn edits(&self, _s: &Self::Spliced, _into: &mut Edits) {}

    /// The live readers of `node` now (after `end_round`), pushed to `out`. Used by the walk
    /// of the dirty sites.
    fn readers(&self, _node: u32, _out: &mut Vec<u32>) {}

    /// The site that starts at `node`, `None` for a node that is dead or no site.
    fn site_of(&self, _node: u32) -> Option<Self::Site> {
        None
    }
}

/// A rewrite that runs on a target.
pub trait Generator<T: Target + Sync>: Sync {
    /// How its windows are laid out.
    fn layout(&self) -> Layout;

    /// Where its rounds take their sites from.
    fn seeding(&self) -> Seeding;

    /// The levels above an edit that the dirty walk covers (`k`).
    fn levels(&self) -> u32 {
        0
    }

    /// The phase names of the engine.
    fn phases(&self) -> Phases {
        Phases {
            rewrite: "rewrite",
            check: "check",
        }
    }

    /// Whether `check` does anything (a generator that checks nothing opens no phase).
    fn checks(&self) -> bool {
        true
    }

    /// Serial. The sites of the round with their priority. `dirty` is `None` in a round that
    /// seeds from the whole target and `Some(sites)` after a round with
    /// [`Seeding::DirtyAfterFirst`].
    ///
    /// # Errors
    /// The diagnostics that end the round.
    fn seeds(&self, t: &mut T, dirty: Option<&[T::Site]>)
    -> Result<Vec<(T::Site, Priority)>, Fail>;

    /// Parallel. The replacement of one window and its gain, `None` for no replacement. Reads
    /// the window and the target (`t`, shared, never written: no splice runs while a wave is
    /// evaluated), so a rewrite that prices new gates reads the network as the wave sees it.
    /// A generator that needs only the window ignores `t`.
    ///
    /// # Errors
    /// The diagnostic that ends the round (the lowest window wins).
    fn rewrite(&self, t: &T, w: &T::Window) -> Result<Option<(T::Replacement, Gain)>, Diagnostic>;

    /// What the replacement reads and writes, for the claims of [`Layout::Claims`]. Both lists
    /// are node numbers; the engine sorts them.
    fn footprint(&self, _w: &T::Window, _r: &T::Replacement, _into: &mut Footprint) {}

    /// Parallel. The check of one splice, after every splice of the wave.
    ///
    /// # Errors
    /// The diagnostic that ends the round (the lowest splice wins).
    fn check(&self, _w: &T::Window, _s: &T::Spliced) -> Result<(), Diagnostic> {
        Ok(())
    }
}
