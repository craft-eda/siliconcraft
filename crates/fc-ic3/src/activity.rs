//! The activity of the registers, for the order of the literals of a cube.
//!
//! Source: `src/ic3/activity.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use std::cmp::Ordering;

use sc_sat::Lit;

use crate::ctx::Ctx;

pub(crate) struct Activity {
    activity: Vec<f64>,
    act_inc: f64,
}

impl Activity {
    pub(crate) fn new(ctx: &Ctx) -> Self {
        Self {
            activity: vec![0.0; ctx.num_regs()],
            act_inc: 1.0,
        }
    }

    fn bump(&mut self, i: usize) {
        self.activity[i] += self.act_inc;
        if self.activity[i] > 1e100 {
            for a in &mut self.activity {
                *a *= 1e-100;
            }
            self.act_inc *= 1e-100;
        }
    }

    pub(crate) fn decay(&mut self) {
        self.act_inc *= 1.0 / 0.9;
    }

    pub(crate) fn bump_cube_activity(&mut self, ctx: &Ctx, cube: &[Lit]) {
        self.decay();
        for l in cube {
            if let Some(i) = ctx.reg_index(l.var()) {
                self.bump(i);
            }
        }
    }

    /// The order of two registers by activity.
    pub(crate) fn cmp(&self, ctx: &Ctx, a: Lit, b: Lit) -> Ordering {
        let get = |l: Lit| ctx.reg_index(l.var()).map_or(0.0, |i| self.activity[i]);
        get(a).total_cmp(&get(b))
    }

    pub(crate) fn sort_by_activity(&self, ctx: &Ctx, cube: &mut [Lit], ascending: bool) {
        if ascending {
            cube.sort_by(|&a, &b| self.cmp(ctx, a, b));
        } else {
            cube.sort_by(|&a, &b| self.cmp(ctx, b, a));
        }
    }
}
