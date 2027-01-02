//! The area a polygon needs: the plain `AREA` of its layer and the rules of `LEF58_AREA`
//! (LEF/DEF 5.8, Layer (Routing)).
//!
//! A polygon needs the largest area of the rules that apply to it. A rule applies unless its
//! exception holds:
//! - `EXCEPTMINWIDTH w`: every part of the polygon is at least `w` wide, in both directions.
//! - `EXCEPTEDGELENGTH e`: an edge is at least `e` long. With two lengths: no edge reaches the
//!   lower one, or an edge reaches the upper one.
//! - `EXCEPTMINSIZE w l ...`: a `w` by `l` rectangle of one of the pairs fits in the polygon, in
//!   either orientation.
//! - `EXCEPTSTEP a b`: an edge at least `a` long has a neighbouring edge shorter than `b`.
//! - `EXCEPTRECTANGLE`: the polygon is a rectangle.
//!
//! `RECTWIDTH` rules are for rectangles only, by the shorter side: the rules of the smallest
//! `rectWidth` that holds it apply in place of every other rule, `AREA` included.
//!
//! A `MASK` rule is for the polygons with metal of its mask; a polygon with metal of several
//! takes the largest. Where the masks are not read, the polygon may be on any of the masks the
//! rules name: each mask is evaluated (its rules and those without `MASK`) and the largest
//! counts.

use craft_db::library::AreaRule;

use crate::poly::{Edge, Geom};
use crate::rules::LayerTech;
use crate::shape::{Masks, number_bit};

impl LayerTech {
    /// The area a polygon of this layer with the geometry `g` needs, in DBU squared. `masks`
    /// are the masks of its shapes, or `None` when they are not read.
    #[must_use]
    pub fn required_area(&self, g: &Geom, masks: Option<Masks>) -> Option<i64> {
        if self.area_rules.is_empty() {
            return self.min_area;
        }
        let mut masked = false;
        let mut out = None;
        for (_, r) in &self.area_rules {
            if let Some(n) = r.mask
                && masks.is_none_or(|m| m & number_bit(n) != 0)
            {
                masked = true;
                out = out.max(self.area_on(r.mask, g));
            }
        }
        if masked { out } else { self.area_on(None, g) }
    }

    /// The area `g` needs on the mask `mask`.
    fn area_on(&self, mask: Option<u32>, g: &Geom) -> Option<i64> {
        let rules = || {
            self.area_rules
                .iter()
                .filter(move |(_, r)| r.mask.is_none() || r.mask == mask)
        };
        let rectangle = g.maxrects.len() == 1;
        if rectangle {
            let r = g.maxrects[0].rect;
            let side = r.width().min(r.height());
            let holds = |r: &AreaRule| r.rect_width.filter(|&w| i64::from(w) >= side);
            if let Some(width) = rules().filter_map(|(_, r)| holds(r)).min() {
                return rules()
                    .filter(|(_, r)| r.rect_width == Some(width))
                    .map(|&(a, _)| a)
                    .max();
            }
        }
        rules()
            .filter(|(_, r)| r.rect_width.is_none() && !excepted(r, g, rectangle))
            .map(|&(a, _)| a)
            .chain(self.min_area)
            .max()
    }
}

/// True when an exception of `r` holds for `g`.
fn excepted(r: &AreaRule, g: &Geom, rectangle: bool) -> bool {
    if r.except_rectangle && rectangle {
        return true;
    }
    if let Some(w) = r.except_min_width.map(i64::from)
        && g.slices_h.iter().all(|s| s.rect.width() >= w)
        && g.slices_v.iter().all(|s| s.rect.height() >= w)
    {
        return true;
    }
    if let Some(e) = r.except_edge_length {
        let longest = g.loops.iter().flatten().map(Edge::len).max().unwrap_or(0);
        if longest >= i64::from(e.max) || e.min.is_some_and(|m| longest < i64::from(m)) {
            return true;
        }
    }
    let fits = |w: i64, l: i64| {
        g.maxrects.iter().any(|m| {
            let (x, y) = (m.rect.width(), m.rect.height());
            (x >= w && y >= l) || (x >= l && y >= w)
        })
    };
    if r.except_min_size
        .iter()
        .any(|m| fits(i64::from(m.width), i64::from(m.length)))
    {
        return true;
    }
    r.except_step.is_some_and(|(long, short)| {
        g.loops.iter().any(|lp| {
            let n = lp.len();
            (0..n).any(|i| {
                lp[i].len() >= i64::from(long)
                    && (lp[(i + n - 1) % n].len() < i64::from(short)
                        || lp[(i + 1) % n].len() < i64::from(short))
            })
        })
    })
}
