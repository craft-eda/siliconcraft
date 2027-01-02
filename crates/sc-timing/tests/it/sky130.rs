//! The packed library on the sky130 high-density library (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::{Arc, OnceLock};

use craft_core::id::LibCellId;
use craft_db::library::{ArcKind, TableVar};
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::Rf;
use sc_timing::delay::nldm::lookup;
use sc_timing::delay::{DelayMode, PackedLib, calc};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn set() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// At every grid point of 20 arcs with two-axis delay tables, `lookup` and the correlate
/// calculator return the stored value bit for bit.
#[test]
fn sky130_correlate_equals_table_at_grid_points() {
    let set = set();
    let (packed, _) = PackedLib::build(set).unwrap();
    let correlate = calc(DelayMode::Correlate);
    let mut arcs_checked = 0;
    let mut points = 0;
    'cells: for raw in 0..set.cell_count() {
        let id = LibCellId::new(raw);
        let master = set.master(id);
        for (arc, rec) in master.arcs.iter().zip(packed.arcs_of(id)) {
            if arc.kind != ArcKind::Combinational {
                continue;
            }
            let before = points;
            for (out, table, slew_table) in [
                (Rf::Rise, &arc.tables.cell_rise, &arc.tables.rise_transition),
                (Rf::Fall, &arc.tables.cell_fall, &arc.tables.fall_transition),
            ] {
                let (Some(t), Some(st)) = (table, slew_table) else {
                    continue;
                };
                // The delay table of sky130 has the input slew and the load on its axes in
                // either order; take the axis of each variable.
                let (Some(v1), Some(v2)) = (t.var_1, t.var_2) else {
                    continue;
                };
                assert!(
                    [v1, v2].contains(&TableVar::InputSlewPs)
                        && [v1, v2].contains(&TableVar::LoadFf)
                );
                let tref = rec.delay[out.idx()].as_ref().unwrap();
                for (i, x1) in t.index_1.iter().enumerate() {
                    for (j, x2) in t.index_2.iter().enumerate() {
                        let stored = t.values[i * t.index_2.len() + j];
                        let got = lookup(tref, &packed.data, *x1, *x2);
                        assert_eq!(got.to_bits(), stored.to_bits(), "{} {i} {j}", master.name);
                        let (slew, load) = if v1 == TableVar::InputSlewPs {
                            (*x1, *x2)
                        } else {
                            (*x2, *x1)
                        };
                        let r = correlate.arc(&packed, rec, slew, load, out).unwrap();
                        assert_eq!(r.delay.to_bits(), stored.to_bits(), "{}", master.name);
                        // The slew table has the same axes when its template is the same; check
                        // it where it does.
                        if st.var_1 == t.var_1 && st.index_1 == t.index_1 && st.index_2 == t.index_2
                        {
                            let want = st.values[i * t.index_2.len() + j];
                            assert_eq!(r.slew.to_bits(), want.to_bits(), "{}", master.name);
                        }
                        points += 1;
                    }
                }
            }
            if points == before {
                continue;
            }
            arcs_checked += 1;
            if arcs_checked == 20 {
                break 'cells;
            }
        }
    }
    assert_eq!(arcs_checked, 20);
    assert!(points > 20 * 2 * 20, "{points}");
}

#[test]
fn sky130_packs_with_the_fit_of_each_arc() {
    let set = set();
    let (packed, notes) = PackedLib::build(set).unwrap();
    assert_eq!(packed.cells.len(), set.cell_count() as usize);
    // The packed arcs are the arcs of the masters, in order.
    let total: usize = (0..set.cell_count())
        .map(|i| set.master(LibCellId::new(i)).arcs.len())
        .sum();
    assert_eq!(packed.arcs.len(), total);
    for n in &notes {
        assert_eq!(n.code().as_str(), "TIM0304");
    }
    // Fits are shared between arcs, so there are fewer fits than arcs.
    assert!(!packed.fits.is_empty() && packed.fits.len() <= packed.arcs.len());
}

/// The 42 arcs with a delay table for one output edge only (asynchronous clear and preset to
/// output) have a fit for that edge. Gain mode follows the fit there and has no delay for the
/// other edge, as the tables have none. No arc with a delay table is left without a fit, so
/// there is no `TIM0302` note.
#[test]
fn sky130_one_edge_arcs_have_a_fit_for_their_edge() {
    let set = set();
    let (packed, _) = PackedLib::build(set).unwrap();
    assert!(
        packed
            .arcs
            .iter()
            .all(|a| a.fit.is_some() || (a.delay[0].is_none() && a.delay[1].is_none())),
        "an arc with a delay table has no fit"
    );
    assert!(packed.fit_fallback_note().is_none());
    let one_edge: Vec<_> = packed
        .arcs
        .iter()
        .filter(|a| a.fit.is_some() && (a.delay[0].is_some() != a.delay[1].is_some()))
        .collect();
    assert_eq!(one_edge.len(), 42);
    for a in &one_edge {
        assert!(
            matches!(a.kind, ArcKind::Clear | ArcKind::Preset),
            "{:?}",
            a.kind
        );
        let (out, other) = if a.delay[0].is_some() {
            (Rf::Rise, Rf::Fall)
        } else {
            (Rf::Fall, Rf::Rise)
        };
        let f = packed.fit_of(a).unwrap();
        assert_eq!(f.rise.is_some(), out == Rf::Rise);
        assert_eq!(f.fall.is_some(), out == Rf::Fall);
        assert!(packed.line_at_slew(a, out, 80.0).is_some());
        assert!(packed.line_at_slew(a, other, 80.0).is_none());
        let e = calc(DelayMode::Gain)
            .arc(&packed, a, 80.0, 6.0, out)
            .unwrap();
        let c = calc(DelayMode::Correlate)
            .arc(&packed, a, 80.0, 6.0, out)
            .unwrap();
        // The fit is not the table, but close to it.
        assert_ne!(e.delay.to_bits(), c.delay.to_bits());
        assert!(
            (e.delay - c.delay).abs() < 0.25 * c.delay.abs() + 10.0,
            "{e:?} {c:?}"
        );
        assert!(
            calc(DelayMode::Gain)
                .arc(&packed, a, 80.0, 6.0, other)
                .is_none()
        );
    }
}

/// The recovery pass of `rebuffer` drops a solution when the least delay of a stage, over no
/// load, takes it under its floor, which holds only when the delay of a stage does not fall as its
/// load grows. On the sky130 buffers of the corpus flow (`buf_1` to `buf_16`), at the input slews
/// from 5 ps to 1.5 ns and the loads from 0 to 300 fF, over both edges, the estimate of a stage
/// never falls with the load.
#[test]
fn sky130_buffer_stage_delay_does_not_fall_with_the_load() {
    use craft_core::geom::Point;
    use sc_buffer::StageModel;
    use sc_timing::stage::{StageCalc, StageSink, StageWire};

    let set = set();
    let (packed, _) = PackedLib::build(set).unwrap();
    for mode in [DelayMode::Gain, DelayMode::Correlate] {
        let calc = StageCalc::new(&packed, None, StageWire::Lumped, mode).unwrap();
        let mut checked = 0;
        for size in [1, 2, 4, 6, 8, 12, 16] {
            let name = format!("sky130_fd_sc_hd__buf_{size}");
            let id = (0..set.cell_count())
                .map(LibCellId::new)
                .find(|&c| set.master(c).name == name)
                .unwrap_or_else(|| panic!("no {name}"));
            for slew in [5.0, 20.0, 60.0, 150.0, 500.0, 1500.0] {
                let mut last = f64::NEG_INFINITY;
                for k in 0..=60 {
                    let cap = 0.1 * f64::from(k) * f64::from(k) / 12.0;
                    let at = Point { x: 0, y: 0 };
                    let est = calc
                        .estimate(
                            id,
                            at,
                            &[StageSink {
                                at,
                                cap_ff: cap,
                                pin: None,
                            }],
                            slew,
                        )
                        .unwrap();
                    if est.delay_ps.is_finite() {
                        assert!(
                            est.delay_ps >= last,
                            "{mode:?} {name} slew {slew} load {cap}: {} after {last}",
                            est.delay_ps
                        );
                        last = est.delay_ps;
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 1_000, "{mode:?}: {checked} points");
    }
}

/// The wire context of the sky130 kit: the table gives the capacitance of signal nets and the
/// layers the resistance; an explicit resistance and an explicit capacitance each replace
/// their own source.
#[test]
fn the_sky130_kit_reads_its_table_and_takes_each_explicit_value_alone() {
    use sc_timing::para::wire_ctx;
    use sc_timing::{TimingKnobs, WireKnobs};
    let tk = TimingKnobs::default();
    let ctx = wire_ctx(set(), &tk, &WireKnobs::default()).unwrap();
    assert!(ctx.c_table.is_some() && only_the_slope_note(&ctx));
    let layer_r = ctx.unit.h.0;
    // The resistance alone: the resistance is the user's, the capacitance the table's.
    let wk = WireKnobs {
        signal_r_kohm_per_um: 0.0123,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(set(), &tk, &wk).unwrap();
    assert!(ctx.c_table.is_some() && only_the_slope_note(&ctx));
    assert_eq!((ctx.unit.h.0, ctx.unit.v.0), (0.0123, 0.0123));
    assert_ne!(layer_r, 0.0123);
    // A capacitance alone: the capacitance is the user's and takes the place of the table, the
    // resistance stays that of the segments.
    let wk = WireKnobs {
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(set(), &tk, &wk).unwrap();
    assert!(ctx.c_table.is_none());
    assert_eq!((ctx.unit.h, ctx.unit.v.1), ((layer_r, 0.2), 0.2));
    // Both replace the table and the segments.
    let wk = WireKnobs {
        signal_r_kohm_per_um: 0.0123,
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(set(), &tk, &wk).unwrap();
    assert!(ctx.c_table.is_none() && only_the_slope_note(&ctx));
    assert_eq!(ctx.unit.h, (0.0123, 0.2));
    assert_eq!(ctx.unit.via, sc_timing::wire::unit_rc::NO_VIA);
    // With the table off the resistance alone leaves the capacitance to the layer mean.
    let wk = WireKnobs {
        signal_r_kohm_per_um: 0.0123,
        signal_c_table: "none".to_owned(),
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(set(), &tk, &wk).unwrap();
    assert!(ctx.c_table.is_none());
    assert_eq!(ctx.unit.h.0, 0.0123);
    // Both with a layer range: the range would choose nothing (`TIM0418`).
    let wk = WireKnobs {
        signal_r_kohm_per_um: 0.0123,
        signal_c_ff_per_um: 0.2,
        signal_layer_range: vec!["met1".to_owned(), "met2".to_owned()],
        ..WireKnobs::default()
    };
    let e = wire_ctx(set(), &tk, &wk).unwrap_err();
    assert_eq!(*e.code(), sc_timing::codes::WIRE_RC_AND_RANGE);
    // A negative value that is not -1 is `TIM0414`, alone as well.
    let wk = WireKnobs {
        signal_c_ff_per_um: -0.5,
        ..WireKnobs::default()
    };
    let e = wire_ctx(set(), &tk, &wk).unwrap_err();
    assert_eq!(*e.code(), sc_timing::codes::WIRE_RC_RANGE);
    assert!(
        e.message.contains("`wire.signal_c_ff_per_um` is -0.5"),
        "{}",
        e.message
    );
}

/// The resistance of the signal wires of the kit without a knob is that of the segments: met1
/// (horizontal) and met2 (vertical), the lowest layers above li1, which holds the pins, with
/// the stacks through mcon and via. The stub capacitance is on the signal unit and not on the
/// clock estimate, and a layer range takes the place of the kit table and chooses the layers of
/// the segments.
#[test]
fn the_sky130_kit_takes_the_resistance_of_its_lowest_layers_and_the_sink_stub() {
    use sc_timing::para::wire_ctx;
    use sc_timing::{TimingKnobs, WireKnobs};
    let tk = TimingKnobs::default();
    let rows = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let layer = |name: &str| {
        set().libs[0]
            .library
            .layers
            .iter()
            .find(|l| l.name == name)
            .unwrap()
            .r_kohm_per_um
            .unwrap()
    };
    let wk = WireKnobs {
        signal_c_sink_ff: 0.03,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(set(), &tk, &wk).unwrap();
    assert_eq!((ctx.unit.h.0, ctx.unit.v.0), (layer("met1"), layer("met2")));
    assert_eq!(ctx.unit.sink_c, 0.03);
    let cut = |name: &str| {
        set().libs[0]
            .library
            .layers
            .iter()
            .find(|l| l.name == name)
            .unwrap()
            .via_r_kohm
            .unwrap()
    };
    assert!(only_the_slope_note(&ctx), "{:?}", ctx.notes);
    assert_eq!(ctx.unit.via.pin, [cut("mcon"), cut("mcon") + cut("via")]);
    assert_eq!(ctx.unit.via.bend, cut("via"));
    assert!(cut("mcon") > 0.0 && cut("via") > 0.0);
    let clock = ctx.clock_unit.clone().unwrap();
    assert_eq!(clock.sink_c, 0.0);
    // The clock row of the kit on the layers of the technology, no stub and no via.
    let c = sc_timing::wire::c_table::clock_c_for_library(&set().libs[0].library.name)
        .unwrap()
        .unwrap();
    assert_eq!((clock.h, clock.v), ((layer("met1"), c), (layer("met2"), c)));
    assert_eq!(clock.via, sc_timing::wire::unit_rc::NO_VIA);
    let lut = sc_steiner::Lut::load().unwrap();
    let env = ctx.env(lut);
    // A net of one sink: the rate of the layer times the detour factor, the stub unchanged.
    let name = &set().libs[0].library.name;
    let f = sc_timing::wire::c_table::CTable::detour_for_library(name)
        .unwrap()
        .unwrap()
        .factor(1);
    assert!(f < 1.0, "{f}");
    let u = env.unit_at(false, 2.0, 1, None).unwrap();
    assert_eq!((u.h.0, u.sink_c), (layer("met1") * f, 0.03));
    // A layer range replaces the kit table, by precedence and with no note, and its lowest
    // layers carry the segments.
    let range = WireKnobs {
        signal_layer_range: rows(&["met2", "met3"]),
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(set(), &tk, &range).unwrap();
    assert!(
        ctx.c_table.is_none() && only_the_slope_note(&ctx),
        "{:?}",
        ctx.notes
    );
    assert_eq!((ctx.unit.h.0, ctx.unit.v.0), (layer("met3"), layer("met2")));
}

/// The unit RC of the clock nets by precedence: the explicit pair, else the mean of the layer
/// range, else the clock row of the kit with the resistance of met1 and met2. No signal knob
/// changes it, and none of these takes a signal rate, so there is no note.
#[test]
fn the_sky130_clock_nets_take_the_clock_row_whatever_the_signal_knobs_say() {
    use sc_timing::para::wire_ctx;
    use sc_timing::{TimingKnobs, WireKnobs};
    let tk = TimingKnobs::default();
    let clock = |wk: &WireKnobs| {
        let ctx = wire_ctx(set(), &tk, wk).unwrap();
        assert_eq!(ctx.clock_note, None);
        let signal = (ctx.unit, ctx.c_table.is_some());
        (ctx.clock_unit.unwrap(), signal)
    };
    let (row, signal) = clock(&WireKnobs::default());
    let c = sc_timing::wire::c_table::clock_c_for_library(&set().libs[0].library.name)
        .unwrap()
        .unwrap();
    assert_eq!((row.h, row.v), ((signal.0.h.0, c), (signal.0.v.0, c)));
    // Routed clock nets have 0.20 to 0.22 fF per um; the layer mean is below 0.09.
    assert!(c > 0.19 && c < 0.23 && signal.0.h.1 < 0.1, "{c} {signal:?}");
    let base = WireKnobs::default;
    let range = || vec!["met2".to_owned(), "met3".to_owned()];
    for wk in [
        WireKnobs {
            signal_c_table: "none".to_owned(),
            ..base()
        },
        WireKnobs {
            signal_c_ff_per_um: 0.3,
            ..base()
        },
        WireKnobs {
            signal_r_kohm_per_um: 0.0123,
            ..base()
        },
        WireKnobs {
            signal_r_kohm_per_um: 0.0123,
            signal_c_ff_per_um: 0.3,
            ..base()
        },
        WireKnobs {
            signal_layer_range: range(),
            ..base()
        },
        WireKnobs {
            signal_c_sink_ff: 0.03,
            ..base()
        },
    ] {
        let (u, s) = clock(&wk);
        assert_eq!(u, row, "{wk:?}");
        assert_ne!(s, signal, "{wk:?} changes the signal wires");
    }
    let (ranged, _) = clock(&WireKnobs {
        clock_layer_range: range(),
        ..base()
    });
    assert!(ranged.h.1 < 0.1, "{ranged:?}");
    assert_ne!(ranged.h, row.h);
    let (pair, _) = clock(&WireKnobs {
        clock_r_kohm_per_um: 0.01,
        clock_c_ff_per_um: 0.4,
        ..base()
    });
    assert_eq!((pair.h, pair.v), ((0.01, 0.4), (0.01, 0.4)));
}

/// The only note of a wire context of this kit is `TIM0452`: no slope of the capacitance over
/// the wire density is set.
fn only_the_slope_note(ctx: &sc_timing::para::WireCtx) -> bool {
    ctx.notes
        .iter()
        .all(|n| *n.code() == sc_timing::codes::WIRE_NO_SLOPE)
}
