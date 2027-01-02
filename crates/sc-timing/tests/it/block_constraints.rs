//! The constraints of a block made from those of its top (needs `SC_SKY130_HD`).
//!
//! The top is the one of `block_exchange`: `clk` reaches the clock port of the block `blk`, the
//! port `c` its data port `j`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "test code: exact values in ps, short names for the commands"
)]

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::ModuleId;
use craft_core::names::NameLookup;
use craft_db::block::BlockCopy;
use craft_db::constraints::{
    ClockSel, Cmd, GroupKind, MinMax, ObjSpec, PathClass, QueryKind, RiseFall, SetupHold, StartEnd,
};
use craft_db::{Db, HierRecord, MasterRef, PortDir};
use sc_timing::{BlockConstraints, Seeding, block_constraints};

use crate::block_exchange::{
    BLOCK_CLK, GAIN, SC, SPLIT_J, add_block, cut_timer, knobs, leaf, net, top_db, top_port,
};
use crate::common;

fn module_named(db: &Db, name: &str) -> ModuleId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .find(|&m| d.modules.is_alive(ModuleId::new(m)) && d.name(*d.modules.name.get(m)) == name)
        .map_or_else(|| panic!("module {name}"), ModuleId::new)
}

fn make(db: &Db) -> Result<BlockConstraints, Diagnostic> {
    let t = cut_timer(db);
    block_constraints(&t, &db.snapshot().design, module_named(db, "blk"))
}

fn of(sdc: &str) -> BlockConstraints {
    make(&top_db(&[("b1", false)], sdc)).unwrap_or_else(|d| panic!("{d:?}"))
}

fn refused(db: &Db) -> (String, String) {
    let e = make(db).expect_err("refused");
    (e.code().as_str().to_owned(), e.message)
}

fn clock_names(c: &BlockConstraints) -> Vec<String> {
    c.cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::CreateClock { name, .. } => name.clone(),
            _ => None,
        })
        .collect()
}

fn sources_of(c: &BlockConstraints, clock: &str) -> Vec<String> {
    let k = c
        .cmds
        .iter()
        .find_map(|k| match &k.cmd {
            Cmd::CreateClock { name, sources, .. } if name.as_deref() == Some(clock) => {
                Some(sources)
            }
            _ => None,
        })
        .unwrap();
    k.iter()
        .flat_map(|o| match o {
            ObjSpec::Query(q) => {
                assert_eq!(q.kind, QueryKind::Ports);
                q.patterns.clone()
            }
            ObjSpec::Name { .. } => panic!("a name"),
        })
        .collect()
}

fn clock_of(o: &ObjSpec) -> String {
    match o {
        ObjSpec::Query(q) => {
            assert_eq!(q.kind, QueryKind::Clocks);
            q.patterns[0].clone()
        }
        ObjSpec::Name { .. } => panic!("a name"),
    }
}

/// The clock of the top at the clock port: name, period and waveform in ps, on the port.
#[test]
fn a_clock_is_declared_on_the_port_it_reaches() {
    let c = of("");
    assert_eq!(c.mode, "default");
    assert_eq!(c.file, "block_blk.sdc");
    assert_eq!(clock_names(&c), ["clk"]);
    assert_eq!(sources_of(&c, "clk"), ["clk"]);
    let Cmd::CreateClock {
        period, waveform, ..
    } = c
        .cmds
        .iter()
        .find_map(|k| matches!(k.cmd, Cmd::CreateClock { .. }).then_some(&k.cmd))
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(period.to_bits(), 10_000.0_f64.to_bits());
    assert_eq!(waveform.as_deref(), Some(&[0.0, 5_000.0][..]));
    // The budgets of the top stay with the top.
    assert!(
        c.cmds
            .iter()
            .all(|k| !matches!(k.cmd, Cmd::SetIoDelay { .. })),
        "{:?}",
        c.cmds
    );
    assert!(matches!(c.cmds[0].cmd, Cmd::SetUnits { .. }));
}

/// A clock that reaches no port is virtual; one defined on the port of a data input is declared
/// there; the table keeps the order of the top.
#[test]
fn virtual_clocks_keep_their_place_and_data_ports_can_carry_a_clock() {
    let c =
        of("create_clock -name vclk -period 7\ncreate_clock -name aux -period 20 [get_ports c]\n");
    assert_eq!(clock_names(&c), ["clk", "vclk", "aux"]);
    assert_eq!(sources_of(&c, "vclk"), Vec::<String>::new());
    assert_eq!(sources_of(&c, "aux"), ["j"]);
}

/// A generated clock whose source is outside the block reaches a port with its resolved period
/// and waveform: the block has no source for it.
#[test]
fn a_generated_clock_with_its_source_outside_is_declared_with_its_numbers() {
    let c =
        of("create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_ports c]\n");
    assert_eq!(clock_names(&c), ["clk", "g"]);
    assert_eq!(sources_of(&c, "g"), ["j"]);
    let Some(Cmd::CreateClock {
        period, waveform, ..
    }) = c
        .cmds
        .iter()
        .map(|k| &k.cmd)
        .find(|k| matches!(k, Cmd::CreateClock { name, .. } if name.as_deref() == Some("g")))
    else {
        panic!()
    };
    assert_eq!(period.to_bits(), 20_000.0_f64.to_bits());
    assert_eq!(waveform.as_deref(), Some(&[0.0, 10_000.0][..]));
}

const CLOCK_SDC: &str = "create_clock -name vclk -period 7\n\
                set_clock_latency 0.5 [get_clocks clk]\n\
                set_clock_latency -source 0.25 -late [get_clocks vclk]\n\
                set_clock_uncertainty 0.2 [get_clocks clk]\n\
                set_clock_uncertainty -from [get_clocks clk] -to [get_clocks vclk] 0.3\n\
                set_clock_transition 0.1 [get_clocks clk]\n\
                set_clock_groups -asynchronous -group [get_clocks clk] -group [get_clocks vclk]\n\
                set_false_path -from [get_clocks clk] -to [get_clocks vclk]\n\
                set_multicycle_path 2 -setup -from [get_clocks vclk] -to [get_clocks clk]\n\
                set_max_delay 3 -from [get_clocks clk] -to [get_clocks vclk]\n";

/// The latencies and the uncertainties of the clocks are copied, in ps, on the clocks of the block.
#[test]
fn latency_and_uncertainty_of_the_clocks_are_copied() {
    let c = of(CLOCK_SDC);
    let lat: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetClockLatency {
                value,
                source,
                rf,
                mm,
                el,
                objects,
                ..
            } => Some((
                *value,
                *source,
                *rf,
                *mm,
                format!("{el:?}"),
                clock_of(&objects[0]),
            )),
            _ => None,
        })
        .collect();
    // One command for each edge and analysis kind of the top, 0.5 ns on `clk` in ps.
    assert_eq!(
        lat.iter().filter(|l| l.5 == "clk" && !l.1).count(),
        4,
        "{lat:?}"
    );
    assert!(
        lat.iter()
            .filter(|l| l.5 == "clk")
            .all(|l| l.0 == 500.0 && l.3 == MinMax::Both)
    );
    let v: Vec<_> = lat.iter().filter(|l| l.5 == "vclk").collect();
    assert_eq!(v.len(), 2, "{lat:?}");
    assert!(v.iter().all(|l| l.0 == 250.0 && l.1 && l.4 == "Late"));
    assert!(v.iter().any(|l| l.2 == RiseFall::Rise) && v.iter().any(|l| l.2 == RiseFall::Fall));
    let unc: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetClockUncertainty {
                value,
                from,
                to,
                objects,
                ..
            } => Some((*value, from.clone(), to.clone(), objects.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(unc.len(), 2, "{unc:?}");
    let simple = unc.iter().find(|u| u.1.is_none()).unwrap();
    assert_eq!(simple.0, 200.0);
    assert_eq!(clock_of(&simple.3[0]), "clk");
    let pair = unc.iter().find(|u| u.1.is_some()).unwrap();
    assert_eq!(pair.0, 300.0);
    let (Some(ClockSel { clocks: f, .. }), Some(ClockSel { clocks: t, .. })) = (&pair.1, &pair.2)
    else {
        panic!()
    };
    assert_eq!(
        (clock_of(&f[0]), clock_of(&t[0])),
        ("clk".into(), "vclk".into())
    );
}

/// The clock transition and the clock groups are copied.
#[test]
fn transitions_and_groups_of_the_clocks_are_copied() {
    let c = of(CLOCK_SDC);
    let tr: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetClockTransition {
                value, mm, clocks, ..
            } => Some((*value, *mm, clock_of(&clocks[0]))),
            _ => None,
        })
        .collect();
    assert_eq!(tr.len(), 4, "{tr:?}");
    assert!(tr.iter().all(|t| t.0 == 100.0 && t.2 == "clk"));
    assert_eq!(tr.iter().filter(|t| t.1 == MinMax::Min).count(), 2);
    let g: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetClockGroups { kind, groups, .. } => Some((*kind, groups.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, GroupKind::Asynchronous);
    let names: Vec<Vec<String>> = g[0]
        .1
        .iter()
        .map(|grp| grp.iter().map(clock_of).collect())
        .collect();
    assert_eq!(names, [["clk"], ["vclk"]]);
}

/// What a design-rule command of the block names.
#[derive(Debug, PartialEq)]
enum Scope {
    Design,
    Clock(String),
}

fn scope_of(o: &ObjSpec) -> Scope {
    match o {
        ObjSpec::Query(q) if q.kind == QueryKind::Design => Scope::Design,
        ObjSpec::Query(q) if q.kind == QueryKind::Clocks => Scope::Clock(q.patterns[0].clone()),
        other => panic!("{other:?}"),
    }
}

/// The design-rule limits of the block as `(class, value, rise or fall, path, scope)`.
fn drc_of(c: &BlockConstraints) -> Vec<(&'static str, f64, RiseFall, PathClass, Scope)> {
    c.cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetMaxTransition {
                value,
                rf,
                path,
                objects,
            } => Some(("transition", *value, *rf, *path, scope_of(&objects[0]))),
            Cmd::SetMaxCapacitance {
                value,
                path,
                objects,
            } => Some((
                "capacitance",
                *value,
                RiseFall::Both,
                *path,
                scope_of(&objects[0]),
            )),
            Cmd::SetMaxFanout { value, objects } => Some((
                "fanout",
                *value,
                RiseFall::Both,
                PathClass::Both,
                scope_of(&objects[0]),
            )),
            _ => None,
        })
        .collect()
}

/// The limits on the whole design hold inside the block, in the units of its file (ps, fF, the
/// fanout load as it is).
#[test]
fn the_limits_of_the_design_are_copied_in_the_units_of_the_file() {
    let c = of("set_max_transition 0.2 [current_design]\n\
                set_max_capacitance 0.05 [current_design]\n\
                set_max_fanout 4 [current_design]\n");
    assert_eq!(
        drc_of(&c),
        [
            (
                "transition",
                200.0,
                RiseFall::Both,
                PathClass::Both,
                Scope::Design
            ),
            (
                "capacitance",
                50.0,
                RiseFall::Both,
                PathClass::Both,
                Scope::Design
            ),
            (
                "fanout",
                4.0,
                RiseFall::Both,
                PathClass::Both,
                Scope::Design
            ),
        ]
    );
}

/// A limit on a clock keeps its clock, its edge and its path class (`-clock_path`,
/// `-data_path`).
#[test]
fn the_limits_of_a_clock_keep_the_clock_the_edge_and_the_path_class() {
    let c = of(
        "set_max_transition -rise -clock_path 0.3 [get_clocks clk]\n\
                set_max_transition -fall -data_path 0.25 [get_clocks clk]\n\
                set_max_capacitance -data_path 0.04 [get_clocks clk]\n",
    );
    let clk = || Scope::Clock("clk".to_owned());
    assert_eq!(
        drc_of(&c),
        [
            ("transition", 300.0, RiseFall::Rise, PathClass::Clock, clk()),
            ("transition", 250.0, RiseFall::Fall, PathClass::Data, clk()),
            ("capacitance", 40.0, RiseFall::Both, PathClass::Data, clk()),
        ]
    );
}

/// A limit on a pin or a port of the top stays with the top.
#[test]
fn the_limits_on_pins_and_ports_of_the_top_stay_with_the_top() {
    let c = of("set_max_transition 0.2 [get_ports c]\n\
                set_max_fanout 3 [get_ports c]\n");
    assert_eq!(drc_of(&c), []);
}

/// The exceptions between clocks are copied, one for each check.
#[test]
fn exceptions_between_clocks_are_copied() {
    let c = of(CLOCK_SDC);
    // A false path and a multicycle path for each check, and the maximum delay.
    let fp = c
        .cmds
        .iter()
        .filter(|k| matches!(k.cmd, Cmd::SetFalsePath { .. }))
        .count();
    assert_eq!(fp, 2, "setup and hold");
    let mc: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetMulticyclePath {
                multiplier,
                sh,
                reference,
                path,
                ..
            } => Some((
                *multiplier,
                *sh,
                *reference,
                clock_of(&path.from[0]),
                clock_of(&path.to[0]),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        mc,
        [(
            2,
            Some(SetupHold::Setup),
            Some(StartEnd::End),
            "vclk".into(),
            "clk".into()
        )]
    );
    let md: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetMaxDelay { value, .. } => Some(*value),
            _ => None,
        })
        .collect();
    assert_eq!(md, [3000.0]);
}

/// An exception that is not between clocks concerns the top alone and is not copied.
#[test]
fn exceptions_of_the_top_are_left_with_the_top() {
    let c = of(
        "set_false_path -from [get_clocks clk] -to [get_cells r1_b1]\n\
                set_false_path -from [get_ports d_b1] -to [get_cells r1_b1]\n",
    );
    assert!(
        c.cmds
            .iter()
            .all(|k| !matches!(k.cmd, Cmd::SetFalsePath { .. })),
        "{:?}",
        c.cmds
    );
}

/// The block that gets the constraints has the clock table of the top: a timer rooted at it
/// takes the times of the top (`TIM0830` would say otherwise), and the commands are in the copy.
#[test]
fn the_block_copy_has_the_clock_table_of_the_top() {
    GAIN.with(|g| g.set(true));
    let sdc = "create_clock -name vclk -period 7\n\
               set_clock_uncertainty 0.2 [get_clocks clk]\n\
               set_clock_groups -asynchronous -group [get_clocks clk] -group [get_clocks vclk]\n";
    let top = top_db(&[("b1", false)], sdc);
    let t = cut_timer(&top);
    let blk = module_named(&top, "blk");
    let c = block_constraints(&t, &top.snapshot().design, blk).unwrap();
    let copy =
        BlockCopy::new_with_constraints(&top, blk, &c.file, &c.mode, c.cmds.clone()).unwrap();
    let mut cut = cut_timer(&top);
    let (first, _) = cut.cut_boundary(SC).unwrap();
    // The copy is a design of its own whose top is the block.
    let snap = copy.db().snapshot();
    assert_eq!(snap.design.constraints.cmds.len(), c.cmds.len());
    let (mut b, _) = sc_timing::Timer::new_seeded(
        &snap,
        &knobs(),
        &sc_timing::WireKnobs::default(),
        &craft_db::DesignPlacement::new(&snap),
        (false, Seeding::Ports(Arc::new(first))),
        &craft_kernel::Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    b.update(&craft_kernel::Job::new(None)).unwrap();
    let v = b.vertex("rb/D").unwrap();
    assert!(b.slack(v, SC, sc_timing::El::Late).unwrap().is_some());
    // The same timer on the unchanged top is refused: its constraints name the top's ports.
    let (first, _) = cut.cut_boundary(SC).unwrap();
    let plain = BlockCopy::new(&top, blk).unwrap();
    let e = seeded_on(&plain, first).err().unwrap();
    assert!(
        matches!(e.code().as_str(), "TIM0201" | "TIM0830"),
        "{}",
        e.message
    );
}

fn seeded_on(copy: &BlockCopy, first: sc_timing::Boundary) -> Result<sc_timing::Timer, Diagnostic> {
    let snap = copy.db().snapshot();
    let (t, _) = sc_timing::Timer::new_seeded(
        &snap,
        &knobs(),
        &sc_timing::WireKnobs::default(),
        &craft_db::DesignPlacement::new(&snap),
        (false, Seeding::Ports(Arc::new(first))),
        &craft_kernel::Job::new(None),
    )?;
    Ok(t)
}

fn expect(sdc: &str, code: &str, words: &[&str]) {
    let e = make(&top_db(&[("b1", false)], sdc))
        .err()
        .unwrap_or_else(|| panic!("not refused: {sdc}"));
    let (c, m) = (e.code().as_str().to_owned(), e.message);
    assert_eq!(c, code, "{sdc}: {m}");
    for w in words {
        assert!(m.contains(w), "{sdc}: `{w}` not in {m}");
    }
}

#[test]
fn a_clock_defined_on_a_pin_of_the_block_is_tim0837() {
    expect(
        "create_clock -name inner -period 5 [get_pins b1/clk]\n",
        "TIM0837",
        &["`inner`", "b1/clk", "`blk`"],
    );
    expect(
        "create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_pins b1/k]\n",
        "TIM0837",
        &["`g`", "b1/k"],
    );
}

#[test]
fn commands_naming_pins_of_the_block_are_tim0838() {
    expect(
        "set_false_path -to [get_pins b1/o]\n",
        "TIM0838",
        &["SetFalsePath", "`b1/o`", "`blk`"],
    );
    expect(
        "set_case_analysis 1 [get_pins b1/j]\n",
        "TIM0838",
        &["SetCaseAnalysis", "`b1/j`"],
    );
    expect(
        "set_false_path -through [get_pins b1/o]\n",
        "TIM0838",
        &["`b1/o`"],
    );
    // Named by the cell they belong to, only the resolved
    // exception sees the pins.
    expect(
        "set_false_path -through [get_pins -of_objects [get_cells b1]]\n",
        "TIM0838",
        &["a false path of the top goes through a pin or a cell of the block `blk`"],
    );
    expect(
        "set_multicycle_path 2 -setup -from [get_pins b1/o]\n",
        "TIM0838",
        &["SetMulticyclePath", "`b1/o`"],
    );
}

#[test]
fn a_port_reached_by_two_clocks_is_tim0839() {
    expect(
        "create_clock -name c1 -period 4 [get_ports c]\n\
         create_clock -name c2 -period 6 -add [get_ports c]\n",
        "TIM0839",
        &["`j`", "`c1`", "`c2`", "`blk`"],
    );
}

#[test]
fn latency_and_uncertainty_on_pins_of_the_block_are_tim0840() {
    expect(
        "set_clock_latency 1 [get_pins b1/clk]\n",
        "TIM0840",
        &["SetClockLatency", "b1/clk"],
    );
    expect(
        "set_clock_uncertainty 1 [get_pins b1/clk]\n",
        "TIM0840",
        &["SetClockUncertainty", "b1/clk"],
    );
    // Named by the cell: only the resolved pins show it.
    expect(
        "set_clock_latency 1 [get_pins -of_objects [get_cells b1]]\n",
        "TIM0840",
        &["latency is set on", "b1/"],
    );
    expect(
        "set_clock_uncertainty 1 [get_pins -of_objects [get_cells b1]]\n",
        "TIM0840",
        &["uncertainty is set on", "b1/"],
    );
}

/// A top with an inverter between the clock port and the clock port of the block.
fn inverted_db() -> Db {
    GAIN.with(|g| g.set(false));
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    add_block(&mut t, blk);
    let clk = net(&mut t, top, "clk");
    top_port(&mut t, top, "clk", PortDir::Input, clk);
    let nclk = net(&mut t, top, "nclk");
    leaf(&mut t, top, "inv", "inv_1", &[("A", clk), ("Y", nclk)]);
    let c = net(&mut t, top, "c");
    top_port(&mut t, top, "c", PortDir::Input, c);
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "b1", top, MasterRef::Module(blk))
        .unwrap();
    let wires = [("clk", nclk), ("i", c), ("j", c)];
    for (p, n) in wires {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    t.set_extension(Arc::new(HierRecord::default().with_block("blk")))
        .unwrap();
    t.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "create_clock -name clk -period 10 [get_ports clk]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    let _ = t.commit("top");
    db
}

#[test]
fn a_clock_that_reaches_a_port_inverted_is_tim0836() {
    let (c, m) = refused(&inverted_db());
    assert_eq!(c, "TIM0836", "{m}");
    assert!(
        m.contains("`clk`") && m.contains("`clk` of the block `blk` inverted"),
        "{m}"
    );
}

fn latencies_of(c: &BlockConstraints, clock: &str, source: bool) -> Vec<(f64, String)> {
    c.cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetClockLatency {
                value,
                source: s,
                el,
                objects,
                ..
            } if *s == source && clock_of(&objects[0]) == clock => {
                Some((*value, format!("{el:?}")))
            }
            _ => None,
        })
        .collect()
}

/// A source latency set on the source port of a clock is the source latency of the clock.
#[test]
fn a_source_latency_on_a_clock_port_is_given_to_the_clock() {
    let c = of("set_clock_latency -source 0.4 [get_ports clk]\n");
    let l = latencies_of(&c, "clk", true);
    assert_eq!(l.len(), 4, "{l:?}");
    assert!(l.iter().all(|x| x.0 == 400.0), "{l:?}");
}

/// A generated clock takes the source latency of its master, which the block cannot see.
#[test]
fn a_generated_clock_has_the_source_latency_of_its_master() {
    let c = of("set_clock_latency -source 0.3 [get_clocks clk]\n\
                create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_ports c]\n\
                set_clock_latency -source -late 0.1 [get_clocks g]\n");
    let g = latencies_of(&c, "g", true);
    assert_eq!(g.len(), 4, "{g:?}");
    for (v, el) in &g {
        let want = if el == "Late" { 400.0 } else { 300.0 };
        assert_eq!(*v, want, "{el}");
    }
}

#[test]
fn a_generated_period_that_is_no_whole_femtosecond_is_tim0841() {
    expect(
        "create_generated_clock -name g -source [get_ports clk] -multiply_by 3 [get_ports c]\n",
        "TIM0841",
        &["`g`", "femtoseconds"],
    );
}

#[test]
fn queries_that_read_more_than_their_names_are_tim0838() {
    expect(
        "set_case_analysis 0 [get_pins -hierarchical */D]\n",
        "TIM0838",
        &["SetCaseAnalysis", "-hierarchical"],
    );
    expect(
        "set_false_path -from [all_registers -clock clk]\n",
        "TIM0838",
        &["SetFalsePath", "all_registers"],
    );
}

#[test]
fn a_constant_at_a_port_is_given_to_the_block() {
    let c = of("set_case_analysis 1 [get_ports c]\n");
    let k: Vec<_> = c
        .cmds
        .iter()
        .filter_map(|k| match &k.cmd {
            Cmd::SetCaseAnalysis { value, objects } => Some((*value, objects.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(k.len(), 1, "{k:?}");
    assert!(k[0].0);
    let ObjSpec::Query(q) = &k[0].1[0] else {
        panic!()
    };
    assert_eq!(
        (q.kind, q.patterns.clone()),
        (QueryKind::Ports, vec!["j".to_owned()])
    );
}

#[test]
fn instances_with_other_constants_leave_the_port_free() {
    SPLIT_J.with(|s| s.set(true));
    let db = top_db(
        &[("b1", false), ("b2", false)],
        "set_case_analysis 1 [get_ports c]\n",
    );
    SPLIT_J.with(|s| s.set(false));
    let c = make(&db).unwrap_or_else(|d| panic!("{d:?}"));
    assert!(
        c.cmds
            .iter()
            .all(|k| !matches!(k.cmd, Cmd::SetCaseAnalysis { .. })),
        "no case value for a port the instances differ at: {:?}",
        c.cmds
    );
    assert_eq!(c.free_constants, 1);
}

#[test]
fn equal_constants_in_every_instance_are_given_and_not_counted() {
    let db = top_db(
        &[("b1", false), ("b2", false)],
        "set_case_analysis 1 [get_ports c]\n",
    );
    let c = make(&db).unwrap_or_else(|d| panic!("{d:?}"));
    let n = c
        .cmds
        .iter()
        .filter(|k| matches!(k.cmd, Cmd::SetCaseAnalysis { value: true, .. }))
        .count();
    assert_eq!((n, c.free_constants), (1, 0));
}

/// A top with an AND gate between the clock port and the clock port of the block, with the
/// gate output as its only fan-out.
fn gated_db() -> Db {
    GAIN.with(|g| g.set(false));
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    add_block(&mut t, blk);
    let clk = net(&mut t, top, "clk");
    top_port(&mut t, top, "clk", PortDir::Input, clk);
    let en = net(&mut t, top, "en");
    top_port(&mut t, top, "en", PortDir::Input, en);
    let gated = net(&mut t, top, "gclk");
    leaf(
        &mut t,
        top,
        "gate",
        "and2_1",
        &[("A", clk), ("B", en), ("X", gated)],
    );
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "b1", top, MasterRef::Module(blk))
        .unwrap();
    for (p, n) in [("clk", gated), ("i", en), ("j", en)] {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    t.set_extension(Arc::new(HierRecord::default().with_block("blk")))
        .unwrap();
    t.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "create_clock -name clk -period 10 [get_ports clk]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    let _ = t.commit("top");
    db
}

#[test]
fn a_clock_through_a_gate_that_only_the_block_uses_is_tim0843() {
    let (c, m) = refused(&gated_db());
    assert_eq!(c, "TIM0843", "{m}");
    assert!(
        m.contains("gate/A") && m.contains("`clk`") && m.contains("`blk`"),
        "{m}"
    );
}

/// A block made from the constraints of its top, used once, gives the slacks of the flat
/// design in the gain regime: a generated clock with the source latency of its master, an
/// uncertainty, a case constant, on the block's own clock port.
#[test]
fn a_block_from_block_constraints_gives_the_flat_slacks() {
    use crate::block_exchange::{flat_timer, slack};
    use sc_timing::{El, exchange_rounds};
    GAIN.with(|g| g.set(true));
    BLOCK_CLK.with(|s| s.set(true));
    let top = top_db(
        &[("b1", false)],
        "set_clock_latency -source 0.3 [get_clocks clk]\n\
         create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_ports ck2]\n\
         set_clock_uncertainty 0.1 [get_clocks g]\n\
         set_case_analysis 1 [get_ports c]\n",
    );
    BLOCK_CLK.with(|s| s.set(false));
    let blk = module_named(&top, "blk");
    let t = cut_timer(&top);
    let c = block_constraints(&t, &top.snapshot().design, blk).unwrap();
    assert_eq!(sources_of(&c, "g"), ["clk"]);
    let copy = BlockCopy::new_with_constraints(&top, blk, &c.file, &c.mode, c.cmds).unwrap();
    let (k, w) = (knobs(), sc_timing::WireKnobs::default());
    let mut x = exchange_rounds(
        &top.snapshot(),
        &[&copy.db().snapshot()],
        (&k, &w),
        (SC, sc_timing::MAX_ROUNDS),
        &craft_kernel::Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let mut flat = flat_timer(&top);
    for el in El::ALL {
        for (pin, in_top) in [("r2_b1/D", true), ("r1_b1/D", true)] {
            let want = slack(&mut flat, pin, el);
            assert!(want.is_some(), "{pin} {el:?}");
            assert_eq!(
                slack(&mut x.top, pin, el).map(f64::to_bits),
                want.map(f64::to_bits),
                "{pin} {el:?} {in_top}"
            );
        }
        let want = slack(&mut flat, "b1/rb/D", el);
        assert!(want.is_some(), "rb/D {el:?}");
        assert_eq!(
            slack(&mut x.blocks[0], "rb/D", el).map(f64::to_bits),
            want.map(f64::to_bits),
            "rb/D {el:?}"
        );
    }
}

#[test]
fn a_spent_scan_is_tim0844_and_not_tim0838() {
    let db = top_db(&[("b1", false)], "set_false_path -to [get_pins */clk]\n");
    let t = cut_timer(&db);
    let d = &db.snapshot().design;
    let blk = module_named(&db, "blk");
    let e = sc_timing::block_constraints_within(&t, d, blk, 1).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0844", "{}", e.message);
    assert!(e.message.contains("`*/clk`"), "{}", e.message);
    // With the steps it needs, the pattern is found to name the block.
    let e = block_constraints(&t, d, blk).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0838", "{}", e.message);
}
