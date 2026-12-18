//! The pass `uniquify` of `synthesize`: gives every module exactly one instance.
//!
//! [`Uniquify`] is the pass of the runner on a [`NetlistSubject`]: it copies each module that is
//! instantiated more than once in one transaction, checks that the power intent record follows
//! the copies (`check_change`) and commits with the label `uniquify`. The check of the pass is
//! exempt: a copy keeps the logic of its module and the pairing of the self-check of a netlist
//! pass is by module name, which the copies change.
//!
//! Power intent: the pass keeps it. The hook of the record follows the copies, and the pass
//! refuses (before it commits) a change that would lose names.
//!
//! Cost: the copies are one serial transaction in proportion to the rows copied.

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};

use crate::netlist::NetlistSubject;

/// The copies of the modules that are instantiated more than once, as a pass of the runner.
#[derive(Debug, Default)]
pub struct Uniquify {
    /// The number of module copies the last run made.
    pub copies: u32,
}

impl Uniquify {
    /// The description of the pass. Its check is exempt: a copy keeps the logic of its module.
    pub const META: PassMeta = PassMeta::new(
        "uniquify",
        "Give every module exactly one instance",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&["synth.self_check_patterns", "run.self_check"])
    .with_codes(&[
        "DB0013", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013",
    ])
    .with_facts(
        &[Fact::Netlist],
        &[],
        &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a copy of a module has the logic of the module; the self-check of a netlist pass pairs loads by module name, which the copies change",
    });
}

impl Pass<NetlistSubject> for Uniquify {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.copies = 0;
        let before = subject.db().snapshot();
        let mut t = subject.db_mut().begin();
        // A copy never takes the name of a module of the Word IR, of its frozen copy (the golden
        // side, which the sign-off pairs with the netlist by name; this pass only reads the
        // names) or of the Bit IR.
        let design = &before.design;
        let mut other: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for ext in [&sc_word::WORD, &sc_word::WORD_GOLDEN] {
            if let Some(ir) = design.ext::<sc_word::WordIr>(ext) {
                other.extend(
                    ir.modules()
                        .into_iter()
                        .map(|m| ir.module_name(m).to_owned()),
                );
            }
        }
        if let Some(bit) = design.ext::<sc_bit::BitIr>(&sc_bit::BIT) {
            other.extend(
                bit.modules()
                    .into_iter()
                    .map(|m| bit.module_name(m).to_owned()),
            );
        }
        let copies =
            sc_db::uniquify_avoiding(&mut t, &|n| other.contains(n)).map_err(Diagnostic::from)?;
        if copies > 0 {
            sc_power_intent::check_change(&before.design, t.design())?;
            for n in t.commit("uniquify").notes {
                env.emit(n);
            }
        }
        self.copies = copies;
        Ok(())
    }
}
