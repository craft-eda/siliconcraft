//! The inputs of the recorded rows of the script parity: the smallest networks found that
//! showed a difference between the ports and ABC when the commands of `RECIPE_A` ran in a row
//! on the network in memory.
//!
//! Each case was found on random AIGs and on the job files of the stage `logic_opt`, then cut down
//! (a node replaced by an input or by one of its fanins, one output kept) while the difference
//! stayed. The networks are data: the ANDs as pairs of operand literals in node order, with the
//! inputs numbered first, so the files of `tests/data/script_*` can be made again from them by
//! [`crate::parity::regenerate`].
//!
//! A group is the commands of a script and its cases; its folder is `script_<commands>` with the
//! spaces and the signs of the commands turned into `_` (see [`Group::pass`]; the whole
//! script of the worker is `script_recipe_a`).

use craft_aiger::{Aig, AigAnd};

use crate::recipe::RECIPE_A_COMMANDS;

/// One network: `inputs` inputs, then `ands` (operand literals, node `1 + inputs + k` for the
/// `k`-th), then the literals of the `outputs`.
struct Net {
    name: &'static str,
    inputs: u32,
    ands: &'static [(u32, u32)],
    outputs: &'static [u32],
}

/// The commands of a script and the networks that tell the ports apart there.
pub struct Group {
    /// The commands, as ABC runs them one after the other on the network in memory.
    pub commands: &'static [&'static str],
    nets: &'static [Net],
}

impl Group {
    /// The folder of the rows in `tests/data`.
    #[must_use]
    pub fn pass(&self) -> String {
        if self.commands == RECIPE_A_COMMANDS {
            return "script_recipe_a".to_owned();
        }
        let text: String = self
            .commands
            .iter()
            .map(|c| c.replace(' ', "").replace('-', "_"))
            .collect::<Vec<_>>()
            .join("_");
        format!("script_{text}")
    }

    /// The script of the rows: `read_aiger {in}; strash; <commands>; write_aiger {out}`.
    #[must_use]
    pub fn script(&self) -> String {
        format!(
            "read_aiger {{in}}; strash; {}; write_aiger {{out}}",
            self.commands.join("; ")
        )
    }

    /// The networks, by name.
    #[must_use]
    pub fn inputs(&self) -> Vec<(String, Aig)> {
        self.nets
            .iter()
            .map(|n| (n.name.to_owned(), n.aig()))
            .collect()
    }
}

impl Net {
    fn aig(&self) -> Aig {
        let ands: Vec<AigAnd> = self
            .ands
            .iter()
            .enumerate()
            .map(|(k, &(a, b))| AigAnd {
                lhs: 2 * (1 + self.inputs + u32::try_from(k).unwrap_or(u32::MAX)),
                rhs0: a.max(b),
                rhs1: a.min(b),
            })
            .collect();
        Aig {
            max_var: self.inputs + u32::try_from(ands.len()).unwrap_or(u32::MAX),
            inputs: (1..=self.inputs).map(|i| 2 * i).collect(),
            outputs: self.outputs.to_vec(),
            ands,
            ..Aig::default()
        }
    }
}

/// The groups of recorded script rows.
#[must_use]
pub fn groups() -> &'static [Group] {
    GROUPS
}

const GROUPS: &[Group] = &[
    Group {
        commands: &["rewrite"],
        nets: &[Net {
            name: "stale_cuts",
            inputs: 7,
            ands: &[
                (5, 2),
                (8, 6),
                (17, 10),
                (18, 9),
                (23, 21),
                (21, 10),
                (26, 23),
                (29, 25),
                (28, 12),
                (31, 14),
                (35, 32),
            ],
            outputs: &[37],
        }],
    },
    Group {
        commands: &["refactor"],
        nets: &[Net {
            name: "replace_cascade",
            inputs: 7,
            ands: &[
                (7, 3),
                (17, 4),
                (18, 16),
                (9, 7),
                (23, 17),
                (20, 11),
                (21, 13),
                (29, 26),
                (31, 27),
                (32, 31),
                (34, 33),
            ],
            outputs: &[14, 36, 25],
        }],
    },
    Group {
        commands: &["balance", "rewrite"],
        nets: &[Net {
            name: "balance_then_rewrite",
            inputs: 7,
            ands: &[
                (6, 4),
                (7, 4),
                (18, 3),
                (20, 16),
                (22, 20),
                (24, 13),
                (25, 8),
                (28, 22),
                (30, 28),
                (27, 11),
                (32, 15),
                (37, 34),
            ],
            outputs: &[39],
        }],
    },
    Group {
        commands: &["balance", "rewrite", "refactor"],
        nets: &[Net {
            name: "operand_order",
            inputs: 10,
            ands: &[
                (11, 8),
                (5, 3),
                (22, 7),
                (25, 22),
                (27, 14),
                (30, 24),
                (28, 27),
                (32, 13),
                (36, 19),
                (35, 17),
                (33, 27),
                (43, 19),
                (40, 39),
                (47, 45),
            ],
            outputs: &[36, 48, 21],
        }],
    },
    Group {
        commands: &RECIPE_A_COMMANDS,
        nets: &[
            Net {
                name: "recipe_a_one",
                inputs: 10,
                ands: &[
                    (5, 3),
                    (23, 6),
                    (25, 9),
                    (26, 4),
                    (29, 15),
                    (31, 10),
                    (32, 24),
                    (29, 16),
                    (37, 29),
                    (34, 2),
                    (40, 39),
                    (43, 19),
                    (45, 39),
                ],
                outputs: &[47, 20, 12],
            },
            Net {
                name: "recipe_a_two",
                inputs: 8,
                ands: &[
                    (4, 2),
                    (19, 7),
                    (18, 6),
                    (20, 2),
                    (18, 6),
                    (24, 22),
                    (29, 27),
                    (11, 2),
                    (32, 25),
                    (31, 12),
                    (35, 14),
                    (37, 34),
                    (40, 39),
                ],
                outputs: &[43, 9, 16],
            },
        ],
    },
];
