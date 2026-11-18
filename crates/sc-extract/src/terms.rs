//! The terms of the capacitance of a net, for the comparison with the reference extraction.
//!
//! `OpenRCX` sums a net's capacitance from table groups: the wire over the substrate only
//! (`OVER 0`), over a metal (`OVER n`), under a metal (`UNDER`), between two metals
//! (`OVER n UNDER m`) and the diagonal one (`DIAGUNDER`), each with a fringe and a coupling
//! column, plus the fringe of via pads. A per-net total hides terms that are too high against
//! terms that are too low, so the extraction keeps the sum of each term of each net. The
//! numbers are the capacitances in fF that [`crate::extract`] adds to the nodes; the coupling
//! column is the coupling to other wires and to the supply wires, folded into ground as in
//! the networks.

use sc_rcx_rules::Context;

/// A table group of the capacitance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// `OVER 0`: no metal above or below.
    Over0,
    /// `OVER n`: metal below only.
    OverN,
    /// `UNDER n`: metal above only.
    Under,
    /// `OVER n UNDER m`: metal below and above.
    OverUnder,
    /// `DIAGUNDER n`: the diagonal term (fringe only).
    Diag,
}

impl Group {
    /// The groups in the order of the columns of [`Terms`].
    pub const ALL: [Group; 5] = [
        Group::Over0,
        Group::OverN,
        Group::Under,
        Group::OverUnder,
        Group::Diag,
    ];

    /// The short name used in tables and files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Group::Over0 => "over0",
            Group::OverN => "overn",
            Group::Under => "under",
            Group::OverUnder => "ou",
            Group::Diag => "diag",
        }
    }

    /// The group of a context; `None` for the resistance tables.
    #[must_use]
    pub fn of(ctx: Context) -> Option<Group> {
        match ctx {
            Context::ResOver => None,
            Context::Over { below: 0 } => Some(Group::Over0),
            Context::Over { .. } => Some(Group::OverN),
            Context::Under { .. } => Some(Group::Under),
            Context::OverUnder { .. } => Some(Group::OverUnder),
            Context::DiagUnder { .. } => Some(Group::Diag),
        }
    }
}

/// The capacitance of one net by term in fF, indexed by [`Group`] as in [`Group::ALL`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Terms {
    /// The fringe column of each group.
    pub fringe: [f64; 5],
    /// The coupling column of each group (0 for the diagonal group).
    pub coupling: [f64; 5],
    /// The fringe of the via pads.
    pub via: f64,
}

impl Terms {
    /// The sum of all terms.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.fringe.iter().sum::<f64>() + self.coupling.iter().sum::<f64>() + self.via
    }
}
