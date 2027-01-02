//! Buffer removal: one buffer planted in front of the three sinks of a net. After the removal of
//! the buffers the repair marked, no plain buffer is left that the design did not have.
//!
//! Mutation: the planted buffer is marked `InstOrigin::Netlist` (`PLANT_ORIGIN`), which the
//! removal of repair buffers does not take, so one buffer is left.
#![allow(
    clippy::unwrap_used,
    clippy::similar_names,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use craft_db::InstOrigin;
use sc_opt::remove::{self, Guard, Scope};
use sc_opt::{BufferPlan, Hier, Names, NetRef, NewBuffer, PinMove, apply};

use super::limits::{Dir, grade};
use crate::common::{cell, flat, origin, pin_of};

const PLANT_ORIGIN: InstOrigin = InstOrigin::Repair;

#[test]
fn a_planted_buffer_is_removed() {
    let mut f = flat();
    let before = f.w.db.snapshot().design;
    let libs = f.w.libs.clone();
    let plain = |d: &craft_db::Design| {
        remove::candidates(
            d,
            d.libs.as_deref().unwrap(),
            0,
            Scope::All(&Guard::default()),
        )
        .len()
    };
    let had = plain(&before);
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        port_moves: Vec::new(),
        nets: vec![f.top],
        buffers: vec![NewBuffer {
            module: f.top,
            cell: cell(&libs, "BUF1"),
            at: origin(),
            input: NetRef::Existing(f.a),
            output: NetRef::New(0),
        }],
        moves: (0..3)
            .map(|s| PinMove {
                pin: pin_of(&before, f.sinks[s], "A"),
                to: NetRef::New(0),
            })
            .collect(),
    };
    let mut names = Names::scan(&before, &[f.top]);
    let mut t = f.w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        &[plan],
        &[],
        PLANT_ORIGIN,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let _ = t.commit("plant");
    let planted = f.w.db.snapshot().design;
    assert_eq!(plain(&planted), had + 1);
    let hier = Hier::new(&planted, &libs).unwrap();
    let marked = remove::candidates(&planted, &libs, 0, Scope::Marked);
    let rp = remove::plan(&hier, &marked);
    let mut t = f.w.db.begin();
    remove::apply(&mut t, &rp).unwrap();
    remove::verify(&hier, &t, Scope::Marked).unwrap();
    let _ = t.commit("remove");
    let after = f.w.db.snapshot().design;
    grade(
        "needless-remove-buffers",
        (plain(&after) - had) as f64,
        0.0,
        "construction: the planted buffer is the only one added",
        Dir::Lower,
    );
}
