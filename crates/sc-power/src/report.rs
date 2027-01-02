//! The result of a power run: the power of every instance and the totals by group.

use std::collections::BTreeMap;

use craft_core::id::InstId;

/// The power of one instance, or the sum of a group, in nW.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InstPower {
    /// The leakage, weighted by the probability of the states of the cell.
    pub leakage_nw: f64,
    /// The internal power of the cell: the energy of the output and input transitions.
    pub internal_nw: f64,
    /// The power that charges the capacitance of the nets the cell drives.
    pub switching_nw: f64,
}

impl InstPower {
    /// The sum of the three parts, in nW.
    #[must_use]
    pub fn total_nw(&self) -> f64 {
        self.leakage_nw + self.internal_nw + self.switching_nw
    }

    /// Adds `o` to `self`, part by part.
    pub fn add(&mut self, o: &InstPower) {
        self.leakage_nw += o.leakage_nw;
        self.internal_nw += o.internal_nw;
        self.switching_nw += o.switching_nw;
    }
}

/// The group an instance is counted in, by the rule in the module comment of [`crate::power`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    /// Every output of the cell is in the clock network (also a cell with no output).
    ClockNetwork,
    /// A register, latch or clock gate that is not in the clock network.
    Registers,
    /// Any other logic cell.
    Combinational,
    /// A macro block.
    Macros,
    /// An I/O pad.
    Io,
}

impl Group {
    /// Every group, in report order.
    pub const ALL: [Group; 5] = [
        Group::ClockNetwork,
        Group::Registers,
        Group::Combinational,
        Group::Macros,
        Group::Io,
    ];

    /// The position of the group in [`Group::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        self as usize
    }

    /// The name of the group in metric names: lower case, no space.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Group::ClockNetwork => "clock_network",
            Group::Registers => "registers",
            Group::Combinational => "combinational",
            Group::Macros => "macros",
            Group::Io => "io",
        }
    }

    /// The name of the group in reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Group::ClockNetwork => "clock network",
            Group::Registers => "registers",
            Group::Combinational => "combinational",
            Group::Macros => "macros",
            Group::Io => "I/O",
        }
    }
}

/// The part of the power of a group that came from the counts of a replay, in nW.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counted {
    /// The leakage of the instances whose states were counted.
    pub leakage_nw: f64,
    /// The internal power of the pins whose groups were counted.
    pub internal_nw: f64,
}

impl Counted {
    /// Adds `o` to `self`, part by part.
    pub fn add(&mut self, o: &Counted) {
        self.leakage_nw += o.leakage_nw;
        self.internal_nw += o.internal_nw;
    }
}

/// The power of one scenario.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerReport {
    /// The name of the scenario.
    pub scenario: String,
    /// The sum of the instances of each group, in instance order. Every group is present.
    pub groups: BTreeMap<Group, InstPower>,
    /// The part of each group that came from counts (`Counted`), zero without a replay.
    pub counted: BTreeMap<Group, Counted>,
    /// The power of every instance of a library cell, in instance order.
    pub per_inst: Vec<(InstId, InstPower)>,
    /// The share of nets whose activity is a default, a clock, propagated or given by the user.
    pub activity_share: [f64; crate::activity::SOURCES],
}

impl PowerReport {
    /// The sum of the groups, in the order of [`Group::ALL`].
    #[must_use]
    pub fn total(&self) -> InstPower {
        let mut t = InstPower::default();
        for g in Group::ALL {
            if let Some(p) = self.groups.get(&g) {
                t.add(p);
            }
        }
        t
    }
}
