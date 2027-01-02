//! Synthetic libraries from Bookshelf geometry.
//!
//! A Bookshelf benchmark has cell sizes and pin offsets but no technology and no timing. The
//! synthetic library gives it one routing layer without R or C, one core site and a unit delay
//! on every input to output pair. One Bookshelf unit is treated as one micron.

use craft_api::diag::Diagnostic;
use std::sync::Arc;

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::SiteId;
use craft_core::id::{FootprintId, LayerId};
use craft_core::units::DbuPerMicron;
use craft_core::work::Probe;
use craft_db::library::format::{self, Meta};
use craft_db::library::model::{
    ArcKind, DelayKind, Direction, Fit, FittedDelay, InputDigest, InputRole, Layer, LayerKind,
    Library, Master, MasterClass, MasterPin, Nldm, PinDirection, PinUse, Sense, Shape, Site,
    SiteClass, SlewFit, Symmetry, TimingArc,
};

use crate::build::{Built, SourceFile};
use crate::codes::{LB0002, LB0005, LB0007, LB0014, LB0029, LB0030, LB0041};
use crate::ctx::Ctx;
use crate::family;
use crate::fit::FitSummary;

/// A pin of a Bookshelf cell.
#[derive(Debug, Clone, PartialEq)]
pub struct SyntheticPin {
    /// The pin name.
    pub name: String,
    /// The pin position relative to the cell centre, in Bookshelf units.
    pub offset: (f64, f64),
    /// The signal direction.
    pub direction: PinDirection,
}

/// How a Bookshelf cell is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticKind {
    /// A movable cell: class `Core`, on the core site.
    Movable,
    /// A fixed terminal that blocks placement: class `Block`, no site.
    Terminal,
    /// A fixed terminal that does not block placement (`terminal_NI`): class `Cover`, no site.
    TerminalNi,
}

/// A cell of a Bookshelf benchmark.
#[derive(Debug, Clone, PartialEq)]
pub struct SyntheticMaster {
    /// The cell name.
    pub name: String,
    /// Width and height in Bookshelf units.
    pub size: (f64, f64),
    /// How the cell is placed.
    pub kind: SyntheticKind,
    /// The pins of the cell.
    pub pins: Vec<SyntheticPin>,
}

/// The cells of a Bookshelf benchmark, as the Bookshelf reader fills them.
#[derive(Debug, Clone, PartialEq)]
pub struct SyntheticSource {
    /// The library name.
    pub name: String,
    /// Width and height of the placement site, in Bookshelf units.
    pub site: (f64, f64),
    /// The cells.
    pub masters: Vec<SyntheticMaster>,
}

/// The semantic knobs of the synthetic path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyntheticKnobs {
    /// Database units per Bookshelf unit. At least 1.
    pub scale: u32,
    /// The delay of every arc, in ps.
    pub unit_delay_ps: f64,
}

impl Default for SyntheticKnobs {
    fn default() -> Self {
        Self {
            scale: 1,
            unit_delay_ps: 1.0,
        }
    }
}

impl SyntheticKnobs {
    /// The knob bytes that go into the input hash: `scale` as a little-endian `u32`, then the
    /// bits of `unit_delay_ps` as a little-endian `u64`.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend_from_slice(&self.scale.to_le_bytes());
        out.extend_from_slice(&self.unit_delay_ps.to_bits().to_le_bytes());
        out
    }
}

/// Converts a length in Bookshelf units to DBU, reporting `LB0007` or `LB0002`.
fn conv(dbu: DbuPerMicron, v: f64, what: &str, ctx: &mut Ctx) -> Dbu {
    conv_counted(dbu, v, what, ctx, &Probe::off())
}

/// [`conv`], counting the steps of the conversion and of the advice into `probe`.
fn conv_counted(dbu: DbuPerMicron, v: f64, what: &str, ctx: &mut Ctx, probe: &Probe) -> Dbu {
    if !v.is_finite() {
        ctx.emit(LB0007, format!("{what} is not finite"), None);
        return 0;
    }
    match dbu.to_dbu_counted(v, probe) {
        Ok(d) => d,
        Err(e) => {
            let hint = sc_bookshelf::scale_advice_counted(dbu, v, &e, probe);
            ctx.emit(LB0002, format!("{what}: {e}{hint}"), None);
            0
        }
    }
}

/// The arc records every synthetic arc shares: every arc has the same delay, so a build holds
/// one copy of each, whatever the number of arcs.
struct Shared {
    tables: Arc<Nldm>,
    fit: Arc<FittedDelay>,
}

impl Shared {
    fn new(knobs: &SyntheticKnobs) -> Self {
        // No sampled range: `samples` is 0 for a synthetic arc.
        let fit = Fit {
            a_ps: knobs.unit_delay_ps,
            b_ps: 0.0,
            c: 0.0,
            e_ps: 0.0,
            rms_ps: 0.0,
            max_ps: 0.0,
            samples: 0,
            clamped: 0,
            slew_lo_ps: 0.0,
            slew_hi_ps: 0.0,
            gain_lo: 0.0,
            gain_hi: 0.0,
            log_term: false,
        };
        let slew = SlewFit {
            f_ps: 0.0,
            g_ps: 0.0,
            k: 0.0,
            rms_ps: 0.0,
        };
        Self {
            tables: Arc::new(Nldm::default()),
            fit: Arc::new(FittedDelay {
                rise: Some(fit.clone()),
                fall: Some(fit),
                rise_slew: Some(slew.clone()),
                fall_slew: Some(slew),
            }),
        }
    }
}

#[allow(clippy::too_many_lines, reason = "one literal per master field")]
fn master(m: &SyntheticMaster, dbu: DbuPerMicron, shared: &Shared, ctx: &mut Ctx) -> Master {
    let size = Point {
        x: conv(dbu, m.size.0, &format!("cell {} width", m.name), ctx),
        y: conv(dbu, m.size.1, &format!("cell {} height", m.name), ctx),
    };
    let mut pins: Vec<MasterPin> = Vec::new();
    for p in &m.pins {
        if pins.iter().any(|q| q.name == p.name) {
            ctx.emit(
                LB0041,
                format!("cell {}: duplicate pin `{}`", m.name, p.name),
                None,
            );
            continue;
        }
        let what = format!("cell {} pin {}", m.name, p.name);
        let at = Point {
            x: conv(dbu, m.size.0 / 2.0 + p.offset.0, &format!("{what} x"), ctx),
            y: conv(dbu, m.size.1 / 2.0 + p.offset.1, &format!("{what} y"), ctx),
        };
        pins.push(MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: p.name.clone(),
            direction: p.direction,
            use_: PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: None,
            three_state: None,
            thresholds: craft_db::library::PinThresholds::default(),
            shapes: vec![Shape {
                layer: LayerId::new(0),
                rect: Rect::new(at, at),
                mask: None,
            }],
            pad: None,
            antenna: craft_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: craft_db::library::RelatedPins::default(),
            power_down: None,
            low_power: craft_db::library::PinLowPower::default(),
            pulse: craft_db::library::PinPulse::default(),
        });
    }
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    let mut arcs = Vec::new();
    if u16::try_from(pins.len()).is_err() {
        ctx.emit(
            LB0029,
            format!("cell {} has more than 65535 pins", m.name),
            None,
        );
        pins.clear();
    }
    for (i, from) in (0u16..).zip(&pins) {
        if from.direction != PinDirection::Input {
            continue;
        }
        for (j, to) in (0u16..).zip(&pins) {
            if to.direction != PinDirection::Output {
                continue;
            }
            arcs.push(TimingArc {
                from: i,
                to: j,
                kind: ArcKind::Combinational,
                sense: Sense::Non,
                when: None,
                tables: Arc::clone(&shared.tables),
                fit: Some(Arc::clone(&shared.fit)),
                sdf: None,
            });
        }
    }
    Master {
        name: m.name.clone(),
        class: match m.kind {
            SyntheticKind::Movable => MasterClass::Core,
            SyntheticKind::Terminal => MasterClass::Block,
            SyntheticKind::TerminalNi => MasterClass::Cover,
        },
        size,
        site: (m.kind == SyntheticKind::Movable).then(|| SiteId::new(0)),
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs,
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
        fixed_mask: false,
        mask_shift: Vec::new(),
    }
}

/// Checks the knobs and returns the DBU scale, or `None` after reporting an error.
fn check_knobs(knobs: &SyntheticKnobs, ctx: &mut Ctx) -> Option<DbuPerMicron> {
    let Ok(dbu) = DbuPerMicron::new(knobs.scale) else {
        ctx.emit(
            LB0014,
            format!(
                "the Bookshelf scale is {}, it must be at least 1",
                knobs.scale
            ),
            None,
        );
        return None;
    };
    if !knobs.unit_delay_ps.is_finite() {
        ctx.emit(LB0007, "the unit delay is not finite", None);
        return None;
    }
    if knobs.unit_delay_ps <= 0.0 {
        ctx.emit(
            LB0030,
            format!(
                "the unit delay is {} ps, it must be positive",
                knobs.unit_delay_ps
            ),
            None,
        );
        return None;
    }
    Some(dbu)
}

/// Builds a synthetic library from Bookshelf cells.
///
/// `files` are the Bookshelf files `src` was read from; the caller guarantees that. They are
/// hashed with role `Bookshelf` in the given order, followed by the knob bytes and
/// `tool_version`. Paths go to the metadata only.
///
/// # Errors
///
/// Returns every diagnostic when any is an error: `LB0014` for a scale of 0, `LB0002` for a
/// length that is not a whole number of DBU, `LB0007` for a length or delay that is not finite,
/// `LB0005` for a repeated cell name, `LB0041` for a repeated pin name, `LB0029` for a cell with more than 65535 pins,
/// `LB0030` for a unit delay that is zero or negative, or an `.sclib` encoding error.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the source: cells, pins, arcs"
)]
pub fn build_synthetic(
    src: &SyntheticSource,
    files: &[SourceFile],
    knobs: &SyntheticKnobs,
    tool_version: &str,
) -> Result<Built, Vec<Diagnostic>> {
    let mut ctx = Ctx::new();
    let dbu = check_knobs(knobs, &mut ctx);
    let Some(dbu) = dbu else {
        return Err(ctx.finish());
    };
    let roles: Vec<(InputRole, &[u8])> = files
        .iter()
        .map(|f| (InputRole::Bookshelf, f.bytes.as_slice()))
        .collect();
    let input_hash = format::input_hash(&roles, &knobs.canonical_bytes(), tool_version);

    let site_size = Point {
        x: conv(dbu, src.site.0, "site width", &mut ctx),
        y: conv(dbu, src.site.1, "site height", &mut ctx),
    };
    let shared = Shared::new(knobs);
    let mut masters: Vec<Master> = src
        .masters
        .iter()
        .map(|m| master(m, dbu, &shared, &mut ctx))
        .collect();
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    for w in masters.windows(2) {
        if w[0].name == w[1].name {
            ctx.emit(LB0005, format!("duplicate cell `{}`", w[0].name), None);
        }
    }
    if ctx.has_errors() {
        return Err(ctx.finish());
    }
    let (families, footprints, _skipped) = family::assign(&mut masters);
    let library = Library {
        route: craft_db::library::RouteRules::default(),
        name: src.name.clone(),
        dbu_per_micron: knobs.scale,
        manufacturing_grid: 1,
        delay: DelayKind::Unit {
            delay_ps: knobs.unit_delay_ps,
        },
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: files
            .iter()
            .map(|f| InputDigest {
                role: InputRole::Bookshelf,
                blake3: *blake3::hash(&f.bytes).as_bytes(),
            })
            .collect(),
        layers: vec![Layer {
            name: "M1".to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point::default(),
            offset: Point::default(),
            width: 0,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
            masks: None,
        }],
        sites: vec![Site {
            name: "core".to_owned(),
            class: SiteClass::Core,
            size: site_size,
            symmetry: Symmetry::default(),
        }],
        masters,
        families,
        footprints,
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
    };
    let meta = Meta {
        tool_version: tool_version.to_owned(),
        input_paths: files.iter().map(|f| f.path.clone()).collect(),
    };
    // `encode` validates once; the body digest is the header field `body_blake3`, so it needs
    // no second validation and no second serialisation (`Library::digest` gives the same bytes).
    let bytes = match format::encode(&library, input_hash, &meta) {
        Ok(b) => b,
        Err(e) => {
            ctx.push(e.into());
            return Err(ctx.finish());
        }
    };
    let digest = match format::body_digest(bytes.as_slice()) {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => {
            ctx.push(e.into());
            return Err(ctx.finish());
        }
        Err(e) => unreachable!("reading a slice does not fail: {e}"),
    };
    Ok(Built {
        library,
        input_hash,
        digest,
        bytes,
        fit_summary: FitSummary::default(),
        diags: ctx.finish(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(name: &str, offset: (f64, f64), direction: PinDirection) -> SyntheticPin {
        SyntheticPin {
            name: name.to_owned(),
            offset,
            direction,
        }
    }

    fn source(masters: Vec<SyntheticMaster>) -> SyntheticSource {
        SyntheticSource {
            name: "bench".to_owned(),
            site: (1.0, 1.0),
            masters,
        }
    }

    fn cell(size: (f64, f64), pins: Vec<SyntheticPin>) -> SyntheticMaster {
        SyntheticMaster {
            name: "c".to_owned(),
            size,
            kind: SyntheticKind::Movable,
            pins,
        }
    }

    fn file(bytes: &[u8]) -> SourceFile {
        SourceFile {
            path: "b.nodes".to_owned(),
            bytes: bytes.to_vec(),
        }
    }

    fn codes(r: Result<Built, Vec<Diagnostic>>) -> Vec<String> {
        r.expect_err("expected an error")
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect()
    }

    #[test]
    fn half_unit_offsets_are_exact() {
        let src = source(vec![cell(
            (3.0, 1.0),
            vec![pin("a", (-1.5, 0.5), PinDirection::Input)],
        )]);
        let b = build_synthetic(
            &src,
            &[file(b"x")],
            &SyntheticKnobs {
                scale: 2,
                ..SyntheticKnobs::default()
            },
            "t",
        )
        .unwrap();
        let m = &b.library.masters[0];
        assert_eq!(m.size, Point { x: 6, y: 2 });
        let at = Point { x: 0, y: 2 };
        assert_eq!(m.pins[0].shapes[0].rect, Rect::new(at, at));
        assert_eq!(m.class, MasterClass::Core);
        assert!(!m.has_liberty);
        assert_eq!(b.library.dbu_per_micron, 2);
    }

    #[test]
    fn synthetic_library_has_published_thresholds_and_no_source_units() {
        let src = source(vec![cell(
            (2.0, 2.0),
            vec![pin("a", (0.0, 0.0), PinDirection::Input)],
        )]);
        let b = build_synthetic(&src, &[file(b"x")], &SyntheticKnobs::default(), "t").unwrap();
        assert_eq!(
            b.library.thresholds,
            craft_db::library::Thresholds::default()
        );
        assert_eq!(b.library.source_units, None);
        assert!(
            b.diags.iter().all(|d| d.code().as_str() != "LB0050"),
            "{:?}",
            b.diags
        );
        for m in &b.library.masters {
            for p in &m.pins {
                assert_eq!(p.thresholds, craft_db::library::PinThresholds::default());
            }
        }
    }

    #[test]
    fn odd_size_needs_scale_two() {
        let src = source(vec![cell(
            (3.0, 2.0),
            vec![pin("a", (0.0, 0.0), PinDirection::Input)],
        )]);
        let one = SyntheticKnobs::default();
        assert_eq!(one.scale, 1);
        let e = build_synthetic(&src, &[], &one, "t").unwrap_err();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].code().as_str(), "LB0002");
        assert!(
            e[0].message.contains("lib.synthetic.scale is 1, use 2"),
            "{}",
            e[0].message
        );
        let two = SyntheticKnobs { scale: 2, ..one };
        let b = build_synthetic(&src, &[], &two, "t").unwrap();
        assert_eq!(b.library.masters[0].size, Point { x: 6, y: 4 });
    }

    #[test]
    fn no_scale_up_to_the_maximum_is_said_once() {
        let src = source(vec![cell(
            (2.0, 2.0),
            vec![pin("a", (0.333_333_3, 0.0), PinDirection::Input)],
        )]);
        let e = build_synthetic(&src, &[], &SyntheticKnobs::default(), "t").unwrap_err();
        assert_eq!(e.len(), 1);
        let m = &e[0].message;
        assert!(
            m.contains("lib.synthetic.scale is 1 and no scale up to 1000000 makes it exact"),
            "{m}"
        );
        assert!(!m.contains("use "), "{m}");
    }

    /// The conversion steps that `n` inexact values cost.
    fn advice_steps(n: u32) -> u64 {
        let dbu = DbuPerMicron::new(1).unwrap();
        let mut ctx = Ctx::new();
        let probe = Probe::counting();
        for i in 0..n {
            conv_counted(dbu, f64::from(i) + 0.333_333_3, "v", &mut ctx, &probe);
        }
        probe.get()
    }

    #[test]
    fn scale_advice_work_is_linear_in_the_number_of_values() {
        let small = advice_steps(1_000);
        let large = advice_steps(100_000);
        println!("steps: 1000 values {small}, 100000 values {large}");
        // The probe counts: at least the conversion and the search of each value.
        assert!(
            small >= 1_000 * 2,
            "{small} steps: the probe counted nothing"
        );
        // A per-value cost that does not depend on the count: 100x the values cost 100x the steps.
        assert_eq!(
            large,
            small * 100,
            "{small} steps for 1000, {large} for 100000"
        );
        // And a small constant per value: a search over scales would cost thousands.
        assert!(large <= 100_000 * 16, "{large} steps for 100000 values");
    }

    #[test]
    fn scale_zero_is_error() {
        let src = source(vec![]);
        let knobs = SyntheticKnobs {
            scale: 0,
            ..SyntheticKnobs::default()
        };
        assert_eq!(codes(build_synthetic(&src, &[], &knobs, "t")), ["LB0014"]);
    }

    #[test]
    fn quarter_unit_is_error() {
        let src = source(vec![cell(
            (2.0, 2.0),
            vec![pin("a", (0.25, 0.0), PinDirection::Input)],
        )]);
        let r = build_synthetic(&src, &[], &SyntheticKnobs::default(), "t");
        assert_eq!(codes(r), ["LB0002"]);
    }

    #[test]
    fn unit_delay_arcs() {
        let src = source(vec![cell(
            (2.0, 2.0),
            vec![
                pin("o", (0.0, 0.0), PinDirection::Output),
                pin("a", (0.0, 0.0), PinDirection::Input),
            ],
        )]);
        let b = build_synthetic(&src, &[file(b"x")], &SyntheticKnobs::default(), "t").unwrap();
        assert_eq!(b.library.delay, DelayKind::Unit { delay_ps: 1.0 });
        let m = &b.library.masters[0];
        assert_eq!(m.arcs.len(), 1);
        let arc = &m.arcs[0];
        assert_eq!((arc.from, arc.to), (0, 1));
        assert_eq!(arc.sense, Sense::Non);
        assert_eq!(*arc.tables, Nldm::default());
        let fit = arc.fit.as_ref().unwrap();
        let (rise, fall) = (fit.rise.as_ref().unwrap(), fit.fall.as_ref().unwrap());
        assert_eq!(rise.a_ps.to_bits(), 1.0f64.to_bits());
        assert_eq!(fall.b_ps.to_bits(), 0.0f64.to_bits());
        for e in [rise, fall] {
            assert_eq!((e.c.to_bits(), e.e_ps.to_bits()), (0, 0));
            assert!(!e.log_term);
            assert_eq!(e.samples, 0);
            assert_eq!((e.slew_lo_ps.to_bits(), e.slew_hi_ps.to_bits()), (0, 0));
        }
        let slew = fit.rise_slew.as_ref().unwrap();
        assert_eq!(
            (
                slew.f_ps.to_bits(),
                slew.g_ps.to_bits(),
                slew.rms_ps.to_bits()
            ),
            (0, 0, 0)
        );
        assert_eq!(fit.fall_slew.as_ref(), Some(slew));
        assert!(b.library.ref_slew.is_none());
        let (lib, hash, _) = format::decode(&b.bytes).unwrap();
        assert_eq!(lib, b.library);
        assert_eq!(hash, b.input_hash);
        assert!(m.family.is_none());
    }

    #[test]
    fn every_arc_shares_one_record() {
        let two = |name: &str| SyntheticMaster {
            name: name.to_owned(),
            ..cell(
                (2.0, 2.0),
                vec![
                    pin("a", (0.0, 0.0), PinDirection::Input),
                    pin("b", (0.0, 0.0), PinDirection::Input),
                    pin("o", (0.0, 0.0), PinDirection::Output),
                ],
            )
        };
        let src = source(vec![two("c1"), two("c2")]);
        let b = build_synthetic(&src, &[file(b"x")], &SyntheticKnobs::default(), "t").unwrap();
        let arcs: Vec<&TimingArc> = b.library.masters.iter().flat_map(|m| &m.arcs).collect();
        assert_eq!(arcs.len(), 4);
        for a in &arcs[1..] {
            assert!(Arc::ptr_eq(&a.tables, &arcs[0].tables));
            assert!(Arc::ptr_eq(
                a.fit.as_ref().unwrap(),
                arcs[0].fit.as_ref().unwrap()
            ));
        }
    }

    #[test]
    fn synthetic_hash_tracks_files_and_knobs() {
        let src = source(vec![cell((2.0, 2.0), vec![])]);
        let k = SyntheticKnobs::default();
        let h = |files: &[SourceFile], k: &SyntheticKnobs| {
            build_synthetic(&src, files, k, "t").unwrap().input_hash
        };
        let base = h(&[file(b"abc")], &k);
        assert_ne!(base, h(&[file(b"abd")], &k));
        let slow = SyntheticKnobs {
            unit_delay_ps: 2.0,
            ..k
        };
        assert_ne!(base, h(&[file(b"abc")], &slow));
        assert_eq!(base, h(&[file(b"abc")], &k));
        let other = build_synthetic(&src, &[file(b"abc")], &k, "t2").unwrap();
        assert_ne!(base, other.input_hash);
    }

    fn input_pin(name: &str) -> SyntheticPin {
        pin(name, (0.0, 0.0), PinDirection::Input)
    }

    #[test]
    fn non_finite_values_are_errors() {
        let k = SyntheticKnobs::default();
        let bad = source(vec![cell((f64::NAN, 1.0), vec![])]);
        assert_eq!(codes(build_synthetic(&bad, &[], &k, "t")), ["LB0007"]);
        let ok = source(vec![]);
        let k = SyntheticKnobs {
            unit_delay_ps: f64::INFINITY,
            ..k
        };
        assert_eq!(codes(build_synthetic(&ok, &[], &k, "t")), ["LB0007"]);
    }

    #[test]
    fn non_positive_delay_is_error() {
        for d in [-1.0, 0.0] {
            let k = SyntheticKnobs {
                unit_delay_ps: d,
                ..SyntheticKnobs::default()
            };
            let r = build_synthetic(&source(vec![]), &[], &k, "t");
            assert_eq!(codes(r), ["LB0030"]);
        }
    }

    #[test]
    fn duplicate_names_are_errors() {
        let k = SyntheticKnobs::default();
        let twice = source(vec![cell((2.0, 2.0), vec![]), cell((2.0, 2.0), vec![])]);
        assert_eq!(codes(build_synthetic(&twice, &[], &k, "t")), ["LB0005"]);
        let pins = source(vec![cell((2.0, 2.0), vec![input_pin("a"), input_pin("a")])]);
        assert_eq!(codes(build_synthetic(&pins, &[], &k, "t")), ["LB0041"]);
    }

    #[test]
    fn too_many_pins_is_error() {
        let pins: Vec<SyntheticPin> = (0..=u32::from(u16::MAX))
            .map(|i| input_pin(&format!("p{i}")))
            .collect();
        let src = source(vec![cell((2.0, 2.0), pins)]);
        let r = build_synthetic(&src, &[], &SyntheticKnobs::default(), "t");
        assert_eq!(codes(r), ["LB0029"]);
    }

    #[test]
    fn terminal_is_a_block_without_site() {
        let mut t = cell((2.0, 2.0), vec![]);
        t.kind = SyntheticKind::Terminal;
        let b = build_synthetic(&source(vec![t]), &[], &SyntheticKnobs::default(), "t").unwrap();
        assert_eq!(b.library.masters[0].class, MasterClass::Block);
        assert_eq!(b.library.masters[0].site, None);
    }

    #[test]
    fn file_order_changes_the_hash() {
        let src = source(vec![]);
        let k = SyntheticKnobs::default();
        let (a, b) = (file(b"one"), file(b"two"));
        let h = |f: &[SourceFile]| build_synthetic(&src, f, &k, "t").unwrap().input_hash;
        assert_ne!(h(&[a.clone(), b.clone()]), h(&[b, a]));
    }
}
