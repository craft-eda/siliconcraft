//! `floorplan.place_pads`: the signal pads of the pad ports and the supply pads, placed on their
//! guides by the I/O rules.
//!
//! The mapping of ports to pads, the layout of each guide and the checks are in
//! `sc_floorplan::pads`; this command reads the design, calls it and applies the plan in one
//! transaction: the signal pads move and are fixed, the supply pads are created, placed and
//! fixed, with their supply pins connected to nothing (`floorplan.finish_io` connects them).

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_db::{MasterRef, PlaceStatus};
use sc_floorplan::codes;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::pins::{PinRequireParam, context};
use crate::registry::Registry;

pub(crate) fn add(reg: &mut Registry) {
    reg.add(Box::new(PlacePadsCmd));
}

/// The parameters of `floorplan.place_pads`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacePadsParams {
    /// The guides to place (`bottom`, `right`, `top`, `left`); the pads of the others stay as
    /// they are. Not given: every guide that has an I/O rule.
    #[serde(default)]
    pub guides: Option<Vec<String>>,
    /// `clean` (a guide that cannot hold its pads is an error) or `report` (the guide keeps its
    /// pads and one note counts the findings). Not given: `clean` (note `FLP0089`).
    #[serde(default)]
    pub require: Option<PinRequireParam>,
}

/// The output of `floorplan.place_pads`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlacePadsOut {
    /// The signal pads placed and fixed.
    pub placed: u32,
    /// The supply pads created, placed and fixed.
    pub created: u32,
    /// The guides placed, in guide order.
    pub guides: Vec<String>,
    /// The guides left as they are because they cannot hold their pads (`require = "report"`).
    pub skipped: Vec<String>,
}

struct PlacePadsCmd;

impl Command<Ctx> for PlacePadsCmd {
    type Params = PlacePadsParams;
    type Output = PlacePadsOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.place_pads",
            "Place the signal pads and the supply pads on their guides",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_plain_strings(&["guides"])
        .with_description(
            "Places the pads of the I/O tables of the pin rule file (`floorplan.pin_rules`) on the guides, which are the four sides of the die at `io.offset_um` inside the die edge, and fixes them. A pad port is a top port whose net reaches the outer pin of a signal pad instance of the top module; its pad moves. Each `io_supply` is a new instance of the supply pad cell of its role, named by the row, with its supply pins connected to nothing yet (`floorplan.finish_io` connects them). A pad port with an I/O rule and no pad is `FLP0080`, a pad port with no rule `FLP0081` (no automatic order is built), a stored rule whose port is gone `PIN0009`, a supply pad name that an instance now has `PIN0050`.\n\n\
            Positions run along a guide from its start, counter-clockwise (the bottom guide from the lower-left corner to the right, the right guide up, the top guide from the upper-right corner to the left, the left guide down), and name the near end of the pad. Pads at absolute positions (`io_pad`, `io_supply` with `at_um`) go first, then each ordered group in its order with its spacing: `even` spreads the free length of the interval equally (gaps before, between and after, positions rounded down to the position grid), `packed` goes from the start of the interval with no gap, `pitch` puts a pad every `pitch_um`. A supply pad `after` a pad goes at the next grid position after the end of that pad (a pad of a group or an `io_pad`); the pad and its supply pads move together when the group spreads. A pad is turned so that its bond pad faces the die edge, without mirroring; the side of the drawn cell that holds the bond pad is where the shapes of its pad pin lie (`FLP0093` when none is clear). An unordered group is `FLP0084`.\n\n\
            A guide that cannot hold its pads is `FLP0085` (the length needed and the length available), `FLP0086` (overlapping pads) or `FLP0087` (a pad outside the guide). With `require = \"report\"` that guide keeps its pads, the others are placed, and one note `FLP0088` counts the findings; `guides` limits the step to the named guides. A failed step changes nothing. Supply pad cells that the libraries no longer give, or that were never decided, are `PIN0051`, `PIN0052`, `PIN0054` and `PIN0063`; a design without I/O rules is `FLP0090`, without a die `FLP0092`. A second run finds the supply pads of the first and stops with `PIN0050`.",
        )
        .with_examples(const { &[Example::flow(
            "Place a pad ring on the IHP I/O library",
            concat!(
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/io.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/ihp_pads.v"] }

[[step]]
path = "die"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/ihp_pads.def" }

[[step]]
path = "rules"
command = "floorplan.pin_rules"
params = { file = "crates/sc-io/testdata/pinrules/ihp_pads.toml" }
"#,
                r#"
[[step]]
path = "pads"
command = "floorplan.place_pads"
params = { require = "clean" }
"#
            ),
        )]})
        .with_see_also(&["floorplan.init", "floorplan.pin_rules", "floorplan.pin_check", "floorplan.place_pins"])
        .with_diagnostics(&["FLP0080", "FLP0081", "FLP0082", "FLP0083", "FLP0084", "FLP0085", "FLP0086", "FLP0087", "FLP0088", "FLP0089", "FLP0090", "FLP0091", "FLP0092", "FLP0093", "PIN0009", "PIN0050", "PIN0051", "PIN0052", "PIN0054", "PIN0057", "PIN0059", "PIN0063", "FLP0009", "FLP0010"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Parasitics],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: PlacePadsParams) -> Result<PlacePadsOut, Diagnostic> {
        let mut notes = Vec::new();
        let require = p.require.unwrap_or_else(|| {
            notes.push(Diagnostic::new(
                codes::PADS_DEFAULT,
                "require is not given: clean (a guide that cannot hold its pads is an error)",
            ));
            PinRequireParam::Clean
        });
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let (libs, top) = context(d)?;
        let plan = sc_floorplan::pads::plan(d, libs, top, p.guides.as_deref())?;
        if require == PinRequireParam::Clean
            && let Some(first) = plan.findings.first()
        {
            let mut e = first.clone();
            if plan.findings.len() > 1 {
                e.message = format!(
                    "{} (and {} more findings on guides that cannot hold their pads)",
                    e.message,
                    plan.findings.len() - 1
                );
            }
            return Err(e);
        }
        if let Some(text) = sc_floorplan::pads::summary(&plan.findings, plan.guides.len()) {
            notes.push(Diagnostic::new(codes::PADS_REPORT, text));
        }
        let top_id = top;
        drop(snap);
        let mut tx = ctx.db.begin();
        let applied = (|| {
            for m in &plan.moves {
                tx.place(m.inst, m.at, m.orient, PlaceStatus::Fixed)?;
            }
            for c in &plan.creates {
                let id = tx.add_inst(&c.name, top_id, MasterRef::LibCell(c.cell))?;
                tx.place(id, c.at, c.orient, PlaceStatus::Fixed)?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(tx);
            return Err(Diagnostic::from(e));
        }
        if !plan.moves.is_empty() || !plan.creates.is_empty() {
            let _ = tx.commit("floorplan.place_pads");
        }
        for n in notes {
            ctx.env.emit(n);
        }
        Ok(PlacePadsOut {
            placed: u32::try_from(plan.moves.len()).unwrap_or(u32::MAX),
            created: u32::try_from(plan.creates.len()).unwrap_or(u32::MAX),
            guides: plan.guides.iter().map(|g| (*g).to_owned()).collect(),
            skipped: plan.skipped.iter().map(|g| (*g).to_owned()).collect(),
        })
    }
}
