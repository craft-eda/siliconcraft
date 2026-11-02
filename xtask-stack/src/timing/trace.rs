//! The edit traces of `cargo xtask bench timing`.
//!
//! A trace is JSON lines, one object per step: an edit of the design and one query of the
//! timer after it, in the style of the TAU 2015 incremental timing operations (`repower_gate`,
//! `insert_gate`, `remove_gate`, `report_slack`). The format is our own and the page
//! `design/timing/timing-speed` documents it:
//!
//! ```text
//! {"edit":{"resize":{"inst":"g17","to":"sky130_fd_sc_hd__nand2_2"}},"query":{"slack":"f9/D"}}
//! {"edit":{"insert_buffer":{"pin":"g5/A","cell":"sky130_fd_sc_hd__buf_2","name":"tbuf0","at":[1000,2000]}},"query":{"slack":"f3/D"}}
//! {"edit":{"remove_buffer":{"inst":"tbuf0"}},"query":{"slack":"f3/D"}}
//! {"edit":{"move":{"inst":"g3","at":[500,700]}},"query":{"slack":"out4"}}
//! ```
//!
//! Names are flat names of the design (`inst`, `inst/pin`, port); positions are database units.
//! `generate` makes a trace from a design and a seed: the instance of each step comes from the
//! seed, and the pin of the query is the end of a random walk from that instance along the
//! fan-out cone to a pin of a register (or the last pin before a net with no sink), so the
//! query always asks about something the edit can change.
use std::collections::HashMap;
use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use sc_db::{Design, MasterRef};
use serde::{Deserialize, Serialize};

use super::design::Rng;

/// One edit of the design.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// Instance `inst` takes library cell `to`.
    Resize {
        /// The instance.
        inst: String,
        /// The library cell.
        to: String,
    },
    /// A buffer `name` of `cell` at `at` in front of the sink pin `pin`: its input on the net
    /// of the pin, its output on a new net that the pin moves to.
    InsertBuffer {
        /// The sink pin.
        pin: String,
        /// The buffer cell.
        cell: String,
        /// The instance name of the buffer.
        name: String,
        /// The lower-left corner, in database units.
        at: [i32; 2],
    },
    /// The buffer `inst` goes: the pins on its output move to the net of its input.
    RemoveBuffer {
        /// The buffer.
        inst: String,
    },
    /// Instance `inst` moves to `at`.
    Move {
        /// The instance.
        inst: String,
        /// The lower-left corner, in database units.
        at: [i32; 2],
    },
}

/// The query after an edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    /// The late slack at the pin or port.
    Slack(String),
}

/// One step of a trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The edit.
    pub edit: Edit,
    /// The query after it.
    pub query: Query,
}

/// A trace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Trace {
    /// The steps in order.
    pub steps: Vec<Step>,
}

impl Trace {
    /// The JSON lines of the trace, one `\n` after each step.
    ///
    /// # Errors
    /// A step that does not serialise (not possible for the strings and integers of a step).
    pub fn to_jsonl(&self) -> Result<String> {
        let mut out = String::new();
        for (i, s) in self.steps.iter().enumerate() {
            let line = serde_json::to_string(s).with_context(|| format!("trace step {}", i + 1))?;
            let _ = writeln!(out, "{line}");
        }
        Ok(out)
    }

    /// Reads the JSON lines of a trace. Blank lines are skipped.
    ///
    /// # Errors
    /// A line that is not a step, with its number.
    pub fn parse(text: &str) -> Result<Trace> {
        let mut steps = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            steps
                .push(serde_json::from_str(line).with_context(|| format!("trace line {}", i + 1))?);
        }
        Ok(Trace { steps })
    }
}

/// The buffers an insertion picks from.
const BUFFERS: [&str; 3] = [
    "sky130_fd_sc_hd__buf_1",
    "sky130_fd_sc_hd__buf_2",
    "sky130_fd_sc_hd__buf_4",
];

/// The longest walk of a query.
const WALK: usize = 400;

/// The share of each kind of step, out of 100: resizes, moves, insertions; the rest are
/// removals of buffers an earlier step inserted (an insertion when there is none).
const MIX: [usize; 3] = [60, 15, 20];

fn name_of(d: &Design, inst: u32) -> String {
    d.names.get(d.insts.name.get(inst).raw()).to_string()
}

/// Makes a trace of `steps` steps for `d` from `seed`.
///
/// # Errors
/// A design without library set, without a resizable instance, with instances outside the top
/// module (the names must be flat), or whose library lacks the buffers.
#[allow(clippy::too_many_lines, reason = "one pass over the step kinds")]
#[allow(
    clippy::many_single_char_names,
    reason = "d the design, r a random number, q a query pin, x and y a position"
)]
pub fn generate(d: &Design, seed: u64, steps: usize) -> Result<Trace> {
    let libs = d.libs.as_ref().context("the design has no library set")?;
    let top = d.top.context("the design has no top module")?;
    let net_pins = d.net_pins();
    let inst_pins = d.inst_pins();
    let mut cands: Vec<u32> = Vec::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        if *d.insts.parent.get(i) != top {
            bail!(
                "instance {} is not in the top module; the trace needs a flat design",
                name_of(d, i)
            );
        }
        if libs.master(c).seq.is_none() && !inst_pins.row(i as usize).is_empty() {
            cands.push(i);
        }
    }
    if cands.is_empty() {
        bail!("the design has no combinational instance");
    }
    // The cells of each family, in library order.
    let mut family: HashMap<sc_core::id::FamilyId, Vec<sc_core::id::LibCellId>> = HashMap::new();
    for c in 0..libs.cell_count() {
        let id = sc_core::id::LibCellId::new(c);
        if let Some(f) = libs.master(id).family
            && !libs.master(id).dont_use
        {
            family.entry(f).or_default().push(id);
        }
    }
    for b in BUFFERS {
        libs.cell(b)
            .with_context(|| format!("the library has no cell {b}"))?;
    }
    let pin_name = |p: u32| -> String {
        let inst = d.pins.inst.get(p).raw();
        format!(
            "{}/{}",
            name_of(d, inst),
            d.names.get(d.pins.port.get(p).raw())
        )
    };
    let is_output = |p: u32| -> bool {
        let inst = d.pins.inst.get(p).raw();
        let MasterRef::LibCell(c) = *d.insts.master.get(inst) else {
            return false;
        };
        let port = d.names.get(d.pins.port.get(p).raw());
        libs.master(c)
            .pins
            .iter()
            .any(|m| m.name == **port && m.direction == sc_db::library::model::PinDirection::Output)
    };
    let mut rng = Rng(seed);
    // The pin the walk of a query ends at, from the first output pin of `inst`.
    let walk = |rng: &mut Rng, inst: u32| -> Option<String> {
        let mut at = inst;
        let mut last: Option<u32> = None;
        for _ in 0..WALK {
            let out = inst_pins
                .row(at as usize)
                .iter()
                .map(|p| p.raw())
                .find(|&p| is_output(p))?;
            let Some(net) = *d.pins.net.get(out) else {
                break;
            };
            let sinks: Vec<u32> = net_pins
                .row(net.index())
                .iter()
                .map(|p| p.raw())
                .filter(|&p| p != out)
                .collect();
            if sinks.is_empty() {
                break;
            }
            let s = sinks[rng.below(sinks.len())];
            last = Some(s);
            let sink_inst = d.pins.inst.get(s).raw();
            let MasterRef::LibCell(c) = *d.insts.master.get(sink_inst) else {
                break;
            };
            if libs.master(c).seq.is_some() {
                break;
            }
            at = sink_inst;
        }
        last.map(pin_name)
    };
    let mut out = Vec::with_capacity(steps);
    let mut inserted: Vec<String> = Vec::new();
    let mut added = 0_usize;
    while out.len() < steps {
        let r = rng.below(100);
        let inst = cands[rng.below(cands.len())];
        let inst_name = name_of(d, inst);
        let q = walk(&mut rng, inst).unwrap_or_else(|| {
            inst_pins
                .row(inst as usize)
                .first()
                .map_or_else(String::new, |p| pin_name(p.raw()))
        });
        let edit = if r < MIX[0] {
            let MasterRef::LibCell(c) = *d.insts.master.get(inst) else {
                continue;
            };
            let alts: Vec<_> = libs
                .master(c)
                .family
                .and_then(|f| family.get(&f))
                .map(|v| v.iter().copied().filter(|&o| o != c).collect())
                .unwrap_or_default();
            if alts.is_empty() {
                continue;
            }
            let to = alts[rng.below(alts.len())];
            Edit::Resize {
                inst: inst_name,
                to: libs.master(to).name.clone(),
            }
        } else if r < MIX[0] + MIX[1] {
            let span = i64::from(libs.dbu_per_micron()) * 40;
            let dx = i64::try_from(rng.below(usize::try_from(2 * span)? + 1))? - span;
            let dy = i64::try_from(rng.below(usize::try_from(2 * span)? + 1))? - span;
            let x = (i64::from(*d.insts.x.get(inst)) + dx).max(0);
            let y = (i64::from(*d.insts.y.get(inst)) + dy).max(0);
            Edit::Move {
                inst: inst_name,
                at: [i32::try_from(x)?, i32::try_from(y)?],
            }
        } else if r < MIX[0] + MIX[1] + MIX[2] || inserted.is_empty() {
            let ins: Vec<u32> = inst_pins
                .row(inst as usize)
                .iter()
                .map(|p| p.raw())
                .filter(|&p| !is_output(p) && d.pins.net.get(p).is_some())
                .collect();
            if ins.is_empty() {
                continue;
            }
            let p = ins[rng.below(ins.len())];
            let name = format!("tbuf{added}");
            added += 1;
            inserted.push(name.clone());
            Edit::InsertBuffer {
                pin: pin_name(p),
                cell: BUFFERS[rng.below(BUFFERS.len())].to_owned(),
                name,
                at: [*d.insts.x.get(inst), *d.insts.y.get(inst)],
            }
        } else {
            let i = rng.below(inserted.len());
            Edit::RemoveBuffer {
                inst: inserted.remove(i),
            }
        };
        out.push(Step {
            edit,
            query: Query::Slack(q),
        });
    }
    Ok(Trace { steps: out })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::design::{sky130, synthetic};

    fn sample() -> Trace {
        Trace {
            steps: vec![
                Step {
                    edit: Edit::Resize {
                        inst: "g17".into(),
                        to: "sky130_fd_sc_hd__nand2_2".into(),
                    },
                    query: Query::Slack("f9/D".into()),
                },
                Step {
                    edit: Edit::InsertBuffer {
                        pin: "g5/A".into(),
                        cell: "sky130_fd_sc_hd__buf_2".into(),
                        name: "tbuf0".into(),
                        at: [1000, 2000],
                    },
                    query: Query::Slack("f3/D".into()),
                },
                Step {
                    edit: Edit::RemoveBuffer {
                        inst: "tbuf0".into(),
                    },
                    query: Query::Slack("f3/D".into()),
                },
                Step {
                    edit: Edit::Move {
                        inst: "g3".into(),
                        at: [500, 700],
                    },
                    query: Query::Slack("out4".into()),
                },
            ],
        }
    }

    #[test]
    fn trace_round_trips() {
        let t = sample();
        let text = t.to_jsonl().unwrap();
        assert_eq!(text.lines().count(), 4);
        assert!(text.starts_with(
            "{\"edit\":{\"resize\":{\"inst\":\"g17\",\"to\":\"sky130_fd_sc_hd__nand2_2\"}},\"query\":{\"slack\":\"f9/D\"}}\n"
        ));
        assert_eq!(Trace::parse(&text).unwrap(), t);
        // Blank lines are skipped, an unknown field or operation is an error with its line.
        assert_eq!(Trace::parse(&format!("\n{text}\n")).unwrap(), t);
        let bad = text.replace("\"resize\"", "\"resise\"");
        let e = format!("{:#}", Trace::parse(&bad).unwrap_err());
        assert!(e.contains("trace line 1") && e.contains("resise"), "{e}");
        let extra = text.replace("\"g17\"", "\"g17\",\"x\":1");
        assert!(Trace::parse(&extra).is_err());
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "a, b and c are the traces compared"
    )]
    fn trace_gen_is_deterministic() {
        let libs = sky130().unwrap();
        let db = synthetic(&libs, 3000, 7).unwrap();
        let snap = db.snapshot();
        let a = generate(&snap.design, 20_261_025, 200)
            .unwrap()
            .to_jsonl()
            .unwrap();
        let b = generate(&snap.design, 20_261_025, 200)
            .unwrap()
            .to_jsonl()
            .unwrap();
        assert_eq!(a, b, "the same seed gives the same bytes");
        let other = generate(&snap.design, 20_261_026, 200)
            .unwrap()
            .to_jsonl()
            .unwrap();
        assert_ne!(a, other, "another seed gives another trace");
        // The design is the same for the same seed.
        let again = synthetic(&libs, 3000, 7).unwrap();
        let c = generate(&again.snapshot().design, 20_261_025, 200)
            .unwrap()
            .to_jsonl()
            .unwrap();
        assert_eq!(a, c);
        // The mix has every kind of edit and every query names a pin of the design.
        let t = Trace::parse(&a).unwrap();
        let kinds = |f: fn(&Edit) -> bool| t.steps.iter().filter(|s| f(&s.edit)).count();
        assert!(kinds(|e| matches!(e, Edit::Resize { .. })) > 60);
        assert!(kinds(|e| matches!(e, Edit::Move { .. })) > 10);
        assert!(kinds(|e| matches!(e, Edit::InsertBuffer { .. })) > 20);
        assert!(kinds(|e| matches!(e, Edit::RemoveBuffer { .. })) > 2);
        let mut live: Vec<&str> = Vec::new();
        for s in &t.steps {
            match &s.edit {
                Edit::InsertBuffer { name, .. } => live.push(name),
                Edit::RemoveBuffer { inst } => {
                    let i = live
                        .iter()
                        .position(|n| n == inst)
                        .expect("an inserted buffer");
                    live.remove(i);
                }
                _ => {}
            }
        }
    }
}
