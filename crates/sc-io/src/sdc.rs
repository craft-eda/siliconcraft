//! Database mapping layer for SDC constraints: converts between `sc-sdc`'s parse model and
//! `craft_db::constraints`, and extracts top-level port names from a netlist for `sizeof_collection`.

use craft_api::diag::Diagnostic;
use craft_db::Design;
use craft_db::constraints as db;
use craft_format::ReadResult;
use sc_sdc as sdc;

/// The ports of the netlist top module of `d`, or `None` when no top is set. The port rows and
/// their names come from `Design::module_ports` and `Design::port_names`, which the timer's
/// source uses too, so both see the same ports under the same names.
#[must_use]
pub fn port_names_from_netlist(d: &Design) -> Option<sdc::PortNames> {
    let top = d.top?;
    let mut out = sdc::PortNames::default();
    for p in d.module_ports(top) {
        let (bit, vector) = d.port_names(p);
        let name = sdc::PortName { bit, vector };
        let dir = *d.ports.dir.get(p);
        if dir != craft_db::PortDir::Output {
            out.inputs.push(name.clone());
        }
        if dir != craft_db::PortDir::Input {
            out.outputs.push(name);
        }
    }
    Some(out)
}

/// Reads an SDC file into database constraints.
///
/// # Errors
///
/// The diagnostics of `sc_sdc::read` on failure.
pub fn read(src: &[u8], file: &str) -> ReadResult<Vec<db::Constraint>> {
    let (cmds, diags) = sdc::read(src, file)?;
    Ok((cmds.into_iter().map(to_db).collect(), diags))
}

/// Reads an SDC file with top-module port names into database constraints.
///
/// # Errors
///
/// The diagnostics of `sc_sdc::read_with` on failure.
pub fn read_with(
    src: &[u8],
    file: &str,
    ports: Option<&sdc::PortNames>,
) -> ReadResult<Vec<db::Constraint>> {
    let (cmds, diags) = sdc::read_with(src, file, ports)?;
    Ok((cmds.into_iter().map(to_db).collect(), diags))
}

/// Reads an SDC file with top-module port names, Tcl variables and skip entries into database
/// constraints.
///
/// # Errors
///
/// The diagnostics of `sc_sdc::read_skipping` on failure.
pub fn read_skipping(
    src: &[u8],
    file: &str,
    ports: Option<&sdc::PortNames>,
    vars: &mut sdc::Vars,
    skips: &[sdc::Skip],
) -> ReadResult<Vec<db::Constraint>> {
    let (cmds, diags) = sdc::read_skipping(src, file, ports, vars, skips)?;
    Ok((cmds.into_iter().map(to_db).collect(), diags))
}

/// Writes stored database constraints as SDC 2.2 text via `sc_sdc::write`.
///
/// # Errors
///
/// The diagnostics of `sc_sdc::write` on failure.
pub fn write(c: &db::Constraints) -> Result<sdc::Written, Vec<Diagnostic>> {
    sdc::write(&from_db(c))
}

/// Maps one parsed `sc-sdc` constraint into a `craft-db` constraint.
#[must_use]
pub fn to_db(c: sdc::Constraint) -> db::Constraint {
    db::Constraint {
        file: c.file,
        at: span_to_db(c.at),
        cmd: cmd_to_db(c.cmd),
    }
}

/// Maps stored `craft-db` constraints into `sc-sdc`'s model for writing.
#[must_use]
pub fn from_db(c: &db::Constraints) -> sdc::Constraints {
    sdc::Constraints {
        files: c.files.clone(),
        file_modes: c.file_modes.clone(),
        cmds: c.cmds.iter().map(constraint_from_db).collect(),
    }
}

fn span_to_db(s: sdc::SrcSpan) -> db::SrcSpan {
    db::SrcSpan {
        start: s.start,
        end: s.end,
    }
}

fn span_from_db(s: db::SrcSpan) -> sdc::SrcSpan {
    sdc::SrcSpan {
        start: s.start,
        end: s.end,
    }
}

fn query_kind_to_db(k: sdc::QueryKind) -> db::QueryKind {
    match k {
        sdc::QueryKind::Ports => db::QueryKind::Ports,
        sdc::QueryKind::Pins => db::QueryKind::Pins,
        sdc::QueryKind::Cells => db::QueryKind::Cells,
        sdc::QueryKind::Nets => db::QueryKind::Nets,
        sdc::QueryKind::Clocks => db::QueryKind::Clocks,
        sdc::QueryKind::AllInputs => db::QueryKind::AllInputs,
        sdc::QueryKind::AllOutputs => db::QueryKind::AllOutputs,
        sdc::QueryKind::AllRegisters => db::QueryKind::AllRegisters,
        sdc::QueryKind::Design => db::QueryKind::Design,
        sdc::QueryKind::LibPin => db::QueryKind::LibPin,
    }
}

fn query_kind_from_db(k: db::QueryKind) -> sdc::QueryKind {
    match k {
        db::QueryKind::Ports => sdc::QueryKind::Ports,
        db::QueryKind::Pins => sdc::QueryKind::Pins,
        db::QueryKind::Cells => sdc::QueryKind::Cells,
        db::QueryKind::Nets => sdc::QueryKind::Nets,
        db::QueryKind::Clocks => sdc::QueryKind::Clocks,
        db::QueryKind::AllInputs => sdc::QueryKind::AllInputs,
        db::QueryKind::AllOutputs => sdc::QueryKind::AllOutputs,
        db::QueryKind::AllRegisters => sdc::QueryKind::AllRegisters,
        db::QueryKind::Design => sdc::QueryKind::Design,
        db::QueryKind::LibPin => sdc::QueryKind::LibPin,
    }
}

fn reg_result_to_db(r: sdc::RegisterResult) -> db::RegisterResult {
    match r {
        sdc::RegisterResult::Cells => db::RegisterResult::Cells,
        sdc::RegisterResult::DataPins => db::RegisterResult::DataPins,
        sdc::RegisterResult::ClockPins => db::RegisterResult::ClockPins,
        sdc::RegisterResult::OutputPins => db::RegisterResult::OutputPins,
    }
}

fn reg_result_from_db(r: db::RegisterResult) -> sdc::RegisterResult {
    match r {
        db::RegisterResult::Cells => sdc::RegisterResult::Cells,
        db::RegisterResult::DataPins => sdc::RegisterResult::DataPins,
        db::RegisterResult::ClockPins => sdc::RegisterResult::ClockPins,
        db::RegisterResult::OutputPins => sdc::RegisterResult::OutputPins,
    }
}

fn query_to_db(q: sdc::Query) -> db::Query {
    db::Query {
        kind: query_kind_to_db(q.kind),
        patterns: q.patterns,
        regexp: q.regexp,
        nocase: q.nocase,
        hierarchical: q.hierarchical,
        reg_clocks: q.reg_clocks,
        reg_rise_clocks: q.reg_rise_clocks,
        reg_fall_clocks: q.reg_fall_clocks,
        reg_result: q.reg_result.map(reg_result_to_db),
        filter: q.filter,
        leaf: q.leaf,
        segments: q.segments,
        of_objects: objs_to_db(q.of_objects),
        objects: objs_to_db(q.objects),
        at: span_to_db(q.at),
    }
}

fn query_from_db(q: &db::Query) -> sdc::Query {
    sdc::Query {
        kind: query_kind_from_db(q.kind),
        patterns: q.patterns.clone(),
        regexp: q.regexp,
        nocase: q.nocase,
        hierarchical: q.hierarchical,
        reg_clocks: q.reg_clocks.clone(),
        reg_rise_clocks: q.reg_rise_clocks.clone(),
        reg_fall_clocks: q.reg_fall_clocks.clone(),
        reg_result: q.reg_result.map(reg_result_from_db),
        filter: q.filter.clone(),
        leaf: q.leaf,
        segments: q.segments,
        of_objects: objs_from_db(&q.of_objects),
        objects: objs_from_db(&q.objects),
        at: span_from_db(q.at),
    }
}

fn obj_to_db(o: sdc::ObjSpec) -> db::ObjSpec {
    match o {
        sdc::ObjSpec::Query(q) => db::ObjSpec::Query(query_to_db(q)),
        sdc::ObjSpec::Name { text, at } => db::ObjSpec::Name {
            text,
            at: span_to_db(at),
        },
    }
}

fn obj_from_db(o: &db::ObjSpec) -> sdc::ObjSpec {
    match o {
        db::ObjSpec::Query(q) => sdc::ObjSpec::Query(query_from_db(q)),
        db::ObjSpec::Name { text, at } => sdc::ObjSpec::Name {
            text: text.clone(),
            at: span_from_db(*at),
        },
    }
}

fn objs_to_db(v: Vec<sdc::ObjSpec>) -> Vec<db::ObjSpec> {
    v.into_iter().map(obj_to_db).collect()
}

fn objs_from_db(v: &[db::ObjSpec]) -> Vec<sdc::ObjSpec> {
    v.iter().map(obj_from_db).collect()
}

fn mm_to_db(m: sdc::MinMax) -> db::MinMax {
    match m {
        sdc::MinMax::Min => db::MinMax::Min,
        sdc::MinMax::Max => db::MinMax::Max,
        sdc::MinMax::Both => db::MinMax::Both,
    }
}

fn mm_from_db(m: db::MinMax) -> sdc::MinMax {
    match m {
        db::MinMax::Min => sdc::MinMax::Min,
        db::MinMax::Max => sdc::MinMax::Max,
        db::MinMax::Both => sdc::MinMax::Both,
    }
}

fn rf_to_db(r: sdc::RiseFall) -> db::RiseFall {
    match r {
        sdc::RiseFall::Rise => db::RiseFall::Rise,
        sdc::RiseFall::Fall => db::RiseFall::Fall,
        sdc::RiseFall::Both => db::RiseFall::Both,
    }
}

fn rf_from_db(r: db::RiseFall) -> sdc::RiseFall {
    match r {
        db::RiseFall::Rise => sdc::RiseFall::Rise,
        db::RiseFall::Fall => sdc::RiseFall::Fall,
        db::RiseFall::Both => sdc::RiseFall::Both,
    }
}

fn path_class_to_db(p: sdc::PathClass) -> db::PathClass {
    match p {
        sdc::PathClass::Data => db::PathClass::Data,
        sdc::PathClass::Clock => db::PathClass::Clock,
        sdc::PathClass::Both => db::PathClass::Both,
    }
}

fn path_class_from_db(p: db::PathClass) -> sdc::PathClass {
    match p {
        db::PathClass::Data => sdc::PathClass::Data,
        db::PathClass::Clock => sdc::PathClass::Clock,
        db::PathClass::Both => sdc::PathClass::Both,
    }
}

fn sh_to_db(s: sdc::SetupHold) -> db::SetupHold {
    match s {
        sdc::SetupHold::Setup => db::SetupHold::Setup,
        sdc::SetupHold::Hold => db::SetupHold::Hold,
        sdc::SetupHold::Both => db::SetupHold::Both,
    }
}

fn sh_from_db(s: db::SetupHold) -> sdc::SetupHold {
    match s {
        db::SetupHold::Setup => sdc::SetupHold::Setup,
        db::SetupHold::Hold => sdc::SetupHold::Hold,
        db::SetupHold::Both => sdc::SetupHold::Both,
    }
}

fn el_to_db(e: sdc::EarlyLate) -> db::EarlyLate {
    match e {
        sdc::EarlyLate::Early => db::EarlyLate::Early,
        sdc::EarlyLate::Late => db::EarlyLate::Late,
        sdc::EarlyLate::Both => db::EarlyLate::Both,
    }
}

fn el_from_db(e: db::EarlyLate) -> sdc::EarlyLate {
    match e {
        db::EarlyLate::Early => sdc::EarlyLate::Early,
        db::EarlyLate::Late => sdc::EarlyLate::Late,
        db::EarlyLate::Both => sdc::EarlyLate::Both,
    }
}

fn se_to_db(s: sdc::StartEnd) -> db::StartEnd {
    match s {
        sdc::StartEnd::Start => db::StartEnd::Start,
        sdc::StartEnd::End => db::StartEnd::End,
    }
}

fn se_from_db(s: db::StartEnd) -> sdc::StartEnd {
    match s {
        db::StartEnd::Start => sdc::StartEnd::Start,
        db::StartEnd::End => sdc::StartEnd::End,
    }
}

fn dir_to_db(d: sdc::IoDir) -> db::IoDir {
    match d {
        sdc::IoDir::Input => db::IoDir::Input,
        sdc::IoDir::Output => db::IoDir::Output,
    }
}

fn dir_from_db(d: db::IoDir) -> sdc::IoDir {
    match d {
        db::IoDir::Input => sdc::IoDir::Input,
        db::IoDir::Output => sdc::IoDir::Output,
    }
}

fn load_kind_to_db(k: sdc::LoadKind) -> db::LoadKind {
    match k {
        sdc::LoadKind::Total => db::LoadKind::Total,
        sdc::LoadKind::Pin => db::LoadKind::Pin,
        sdc::LoadKind::Wire => db::LoadKind::Wire,
    }
}

fn load_kind_from_db(k: db::LoadKind) -> sdc::LoadKind {
    match k {
        db::LoadKind::Total => sdc::LoadKind::Total,
        db::LoadKind::Pin => sdc::LoadKind::Pin,
        db::LoadKind::Wire => sdc::LoadKind::Wire,
    }
}

fn group_kind_to_db(k: sdc::GroupKind) -> db::GroupKind {
    match k {
        sdc::GroupKind::Asynchronous => db::GroupKind::Asynchronous,
        sdc::GroupKind::LogicallyExclusive => db::GroupKind::LogicallyExclusive,
        sdc::GroupKind::PhysicallyExclusive => db::GroupKind::PhysicallyExclusive,
    }
}

fn group_kind_from_db(k: db::GroupKind) -> sdc::GroupKind {
    match k {
        db::GroupKind::Asynchronous => sdc::GroupKind::Asynchronous,
        db::GroupKind::LogicallyExclusive => sdc::GroupKind::LogicallyExclusive,
        db::GroupKind::PhysicallyExclusive => sdc::GroupKind::PhysicallyExclusive,
    }
}

fn sense_kind_to_db(k: sdc::SenseKind) -> db::SenseKind {
    match k {
        sdc::SenseKind::Positive => db::SenseKind::Positive,
        sdc::SenseKind::Negative => db::SenseKind::Negative,
        sdc::SenseKind::Stop => db::SenseKind::Stop,
    }
}

fn sense_kind_from_db(k: db::SenseKind) -> sdc::SenseKind {
    match k {
        db::SenseKind::Positive => sdc::SenseKind::Positive,
        db::SenseKind::Negative => sdc::SenseKind::Negative,
        db::SenseKind::Stop => sdc::SenseKind::Stop,
    }
}

fn unit_to_db(u: sdc::Unit) -> db::Unit {
    db::Unit {
        multiplier: u.multiplier,
        unit: u.unit,
    }
}

fn unit_from_db(u: &db::Unit) -> sdc::Unit {
    sdc::Unit {
        multiplier: u.multiplier,
        unit: u.unit.clone(),
    }
}

fn path_to_db(p: sdc::PathSpec) -> db::PathSpec {
    db::PathSpec {
        from: objs_to_db(p.from),
        to: objs_to_db(p.to),
        through: p.through.into_iter().map(objs_to_db).collect(),
        through_rf: p.through_rf.into_iter().map(rf_to_db).collect(),
    }
}

fn path_from_db(p: &db::PathSpec) -> sdc::PathSpec {
    sdc::PathSpec {
        from: objs_from_db(&p.from),
        to: objs_from_db(&p.to),
        through: p.through.iter().map(|v| objs_from_db(v)).collect(),
        through_rf: p.through_rf.iter().copied().map(rf_from_db).collect(),
    }
}

fn sel_to_db(s: sdc::ClockSel) -> db::ClockSel {
    db::ClockSel {
        edge: rf_to_db(s.edge),
        clocks: objs_to_db(s.clocks),
    }
}

fn sel_from_db(s: &db::ClockSel) -> sdc::ClockSel {
    sdc::ClockSel {
        edge: rf_from_db(s.edge),
        clocks: objs_from_db(&s.clocks),
    }
}

fn cmd_to_db(cmd: sdc::Cmd) -> db::Cmd {
    match cmd {
        sdc::Cmd::CurrentDesign { name } => db::Cmd::CurrentDesign { name },
        sdc::Cmd::SetUnits {
            time,
            capacitance,
            resistance,
            voltage,
            current,
            power,
        } => db::Cmd::SetUnits {
            time: time.map(unit_to_db),
            capacitance: capacitance.map(unit_to_db),
            resistance: resistance.map(unit_to_db),
            voltage: voltage.map(unit_to_db),
            current: current.map(unit_to_db),
            power: power.map(unit_to_db),
        },
        sdc::Cmd::CreateClock {
            name,
            period,
            waveform,
            sources,
            add,
        } => db::Cmd::CreateClock {
            name,
            period,
            waveform,
            sources: objs_to_db(sources),
            add,
        },
        sdc::Cmd::CreateGeneratedClock {
            name,
            source,
            master,
            divide_by,
            multiply_by,
            edges,
            invert,
            add,
            targets,
        } => db::Cmd::CreateGeneratedClock {
            name,
            source: objs_to_db(source),
            master: master.map(obj_to_db),
            divide_by,
            multiply_by,
            edges,
            invert,
            add,
            targets: objs_to_db(targets),
        },
        sdc::Cmd::SetClockLatency {
            value,
            source,
            rf,
            mm,
            el,
            clocks,
            objects,
        } => db::Cmd::SetClockLatency {
            value,
            source,
            rf: rf_to_db(rf),
            mm: mm_to_db(mm),
            el: el_to_db(el),
            clocks: objs_to_db(clocks),
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetClockUncertainty {
            value,
            sh,
            from,
            to,
            objects,
        } => db::Cmd::SetClockUncertainty {
            value,
            sh: sh_to_db(sh),
            from: from.map(sel_to_db),
            to: to.map(sel_to_db),
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetClockGroups {
            name,
            kind,
            groups,
            allow_paths,
        } => db::Cmd::SetClockGroups {
            name,
            kind: group_kind_to_db(kind),
            groups: groups.into_iter().map(objs_to_db).collect(),
            allow_paths,
        },
        other => cmd_to_db_io_and_rules(other),
    }
}

fn cmd_to_db_io_and_rules(cmd: sdc::Cmd) -> db::Cmd {
    match cmd {
        sdc::Cmd::SetIoDelay {
            dir,
            value,
            clock,
            clock_fall,
            add_delay,
            source_latency_included,
            network_latency_included,
            reference_pin,
            rf,
            mm,
            ports,
        } => db::Cmd::SetIoDelay {
            dir: dir_to_db(dir),
            value,
            clock: clock.map(obj_to_db),
            clock_fall,
            add_delay,
            source_latency_included,
            network_latency_included,
            reference_pin: reference_pin.map(obj_to_db),
            rf: rf_to_db(rf),
            mm: mm_to_db(mm),
            ports: objs_to_db(ports),
        },
        sdc::Cmd::SetLoad {
            value,
            mm,
            kind,
            objects,
        } => db::Cmd::SetLoad {
            value,
            mm: mm_to_db(mm),
            kind: load_kind_to_db(kind),
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetDrivingCell {
            lib_cell,
            library,
            pin,
            from_pin,
            rf,
            mm,
            input_transition_rise,
            input_transition_fall,
            ports,
        } => db::Cmd::SetDrivingCell {
            lib_cell,
            library,
            pin,
            from_pin,
            rf: rf_to_db(rf),
            mm: mm_to_db(mm),
            input_transition_rise,
            input_transition_fall,
            ports: objs_to_db(ports),
        },
        sdc::Cmd::SetInputTransition {
            value,
            rf,
            mm,
            ports,
        } => db::Cmd::SetInputTransition {
            value,
            rf: rf_to_db(rf),
            mm: mm_to_db(mm),
            ports: objs_to_db(ports),
        },
        sdc::Cmd::SetFalsePath { sh, rf, path } => db::Cmd::SetFalsePath {
            sh: sh_to_db(sh),
            rf: rf_to_db(rf),
            path: path_to_db(path),
        },
        sdc::Cmd::SetMulticyclePath {
            multiplier,
            sh,
            rf,
            reference,
            path,
        } => db::Cmd::SetMulticyclePath {
            multiplier,
            sh: sh.map(sh_to_db),
            rf: rf_to_db(rf),
            reference: reference.map(se_to_db),
            path: path_to_db(path),
        },
        sdc::Cmd::SetMaxDelay { value, rf, path } => db::Cmd::SetMaxDelay {
            value,
            rf: rf_to_db(rf),
            path: path_to_db(path),
        },
        other => cmd_to_db_misc(other),
    }
}

fn cmd_to_db_misc(cmd: sdc::Cmd) -> db::Cmd {
    match cmd {
        sdc::Cmd::SetIoLatency { value, clock } => db::Cmd::SetIoLatency {
            value,
            clock: obj_to_db(clock),
        },
        sdc::Cmd::SetIdealNetwork {
            no_propagate,
            objects,
        } => db::Cmd::SetIdealNetwork {
            no_propagate,
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetMaxTransition {
            value,
            rf,
            path,
            objects,
        } => db::Cmd::SetMaxTransition {
            value,
            rf: rf_to_db(rf),
            path: path_class_to_db(path),
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetMaxCapacitance {
            value,
            path,
            objects,
        } => db::Cmd::SetMaxCapacitance {
            value,
            path: path_class_to_db(path),
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetMaxFanout { value, objects } => db::Cmd::SetMaxFanout {
            value,
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetCaseAnalysis { value, objects } => db::Cmd::SetCaseAnalysis {
            value,
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetPropagatedClock { objects } => db::Cmd::SetPropagatedClock {
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetSense {
            kind,
            path,
            clocks,
            clock_leaf,
            pins,
        } => db::Cmd::SetSense {
            kind: sense_kind_to_db(kind),
            path: path_class_to_db(path),
            clocks: objs_to_db(clocks),
            clock_leaf,
            pins: objs_to_db(pins),
        },
        sdc::Cmd::SetDisableClockGatingCheck { objects } => db::Cmd::SetDisableClockGatingCheck {
            objects: objs_to_db(objects),
        },
        sdc::Cmd::KnownMissing { pattern, reason } => db::Cmd::KnownMissing { pattern, reason },
        sdc::Cmd::SetLoadOf {
            lib_pin,
            mm,
            kind,
            objects,
        } => db::Cmd::SetLoadOf {
            lib_pin,
            mm: mm_to_db(mm),
            kind: load_kind_to_db(kind),
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetDontTouch { value, objects } => db::Cmd::SetDontTouch {
            value,
            objects: objs_to_db(objects),
        },
        sdc::Cmd::SetClockTransition {
            value,
            rf,
            mm,
            clocks,
        } => db::Cmd::SetClockTransition {
            value,
            rf: rf_to_db(rf),
            mm: mm_to_db(mm),
            clocks: objs_to_db(clocks),
        },
        other => cmd_to_db(other),
    }
}

fn constraint_from_db(c: &db::Constraint) -> sdc::Constraint {
    sdc::Constraint {
        file: c.file,
        at: span_from_db(c.at),
        cmd: cmd_from_db(&c.cmd),
    }
}

fn cmd_from_db(cmd: &db::Cmd) -> sdc::Cmd {
    match cmd {
        db::Cmd::CurrentDesign { name } => sdc::Cmd::CurrentDesign { name: name.clone() },
        db::Cmd::SetUnits {
            time,
            capacitance,
            resistance,
            voltage,
            current,
            power,
        } => sdc::Cmd::SetUnits {
            time: time.as_ref().map(unit_from_db),
            capacitance: capacitance.as_ref().map(unit_from_db),
            resistance: resistance.as_ref().map(unit_from_db),
            voltage: voltage.as_ref().map(unit_from_db),
            current: current.as_ref().map(unit_from_db),
            power: power.as_ref().map(unit_from_db),
        },
        db::Cmd::CreateClock {
            name,
            period,
            waveform,
            sources,
            add,
        } => sdc::Cmd::CreateClock {
            name: name.clone(),
            period: *period,
            waveform: waveform.clone(),
            sources: objs_from_db(sources),
            add: *add,
        },
        db::Cmd::CreateGeneratedClock {
            name,
            source,
            master,
            divide_by,
            multiply_by,
            edges,
            invert,
            add,
            targets,
        } => sdc::Cmd::CreateGeneratedClock {
            name: name.clone(),
            source: objs_from_db(source),
            master: master.as_ref().map(obj_from_db),
            divide_by: *divide_by,
            multiply_by: *multiply_by,
            edges: edges.clone(),
            invert: *invert,
            add: *add,
            targets: objs_from_db(targets),
        },
        db::Cmd::SetClockLatency {
            value,
            source,
            rf,
            mm,
            el,
            clocks,
            objects,
        } => sdc::Cmd::SetClockLatency {
            value: *value,
            source: *source,
            rf: rf_from_db(*rf),
            mm: mm_from_db(*mm),
            el: el_from_db(*el),
            clocks: objs_from_db(clocks),
            objects: objs_from_db(objects),
        },
        db::Cmd::SetClockUncertainty {
            value,
            sh,
            from,
            to,
            objects,
        } => sdc::Cmd::SetClockUncertainty {
            value: *value,
            sh: sh_from_db(*sh),
            from: from.as_ref().map(sel_from_db),
            to: to.as_ref().map(sel_from_db),
            objects: objs_from_db(objects),
        },
        db::Cmd::SetClockGroups {
            name,
            kind,
            groups,
            allow_paths,
        } => sdc::Cmd::SetClockGroups {
            name: name.clone(),
            kind: group_kind_from_db(*kind),
            groups: groups.iter().map(|g| objs_from_db(g)).collect(),
            allow_paths: *allow_paths,
        },
        other => cmd_from_db_io_and_rules(other),
    }
}

fn cmd_from_db_io_and_rules(cmd: &db::Cmd) -> sdc::Cmd {
    match cmd {
        db::Cmd::SetIoDelay {
            dir,
            value,
            clock,
            clock_fall,
            add_delay,
            source_latency_included,
            network_latency_included,
            reference_pin,
            rf,
            mm,
            ports,
        } => sdc::Cmd::SetIoDelay {
            dir: dir_from_db(*dir),
            value: *value,
            clock: clock.as_ref().map(obj_from_db),
            clock_fall: *clock_fall,
            add_delay: *add_delay,
            source_latency_included: *source_latency_included,
            network_latency_included: *network_latency_included,
            reference_pin: reference_pin.as_ref().map(obj_from_db),
            rf: rf_from_db(*rf),
            mm: mm_from_db(*mm),
            ports: objs_from_db(ports),
        },
        db::Cmd::SetLoad {
            value,
            mm,
            kind,
            objects,
        } => sdc::Cmd::SetLoad {
            value: *value,
            mm: mm_from_db(*mm),
            kind: load_kind_from_db(*kind),
            objects: objs_from_db(objects),
        },
        db::Cmd::SetDrivingCell {
            lib_cell,
            library,
            pin,
            from_pin,
            rf,
            mm,
            input_transition_rise,
            input_transition_fall,
            ports,
        } => sdc::Cmd::SetDrivingCell {
            lib_cell: lib_cell.clone(),
            library: library.clone(),
            pin: pin.clone(),
            from_pin: from_pin.clone(),
            rf: rf_from_db(*rf),
            mm: mm_from_db(*mm),
            input_transition_rise: *input_transition_rise,
            input_transition_fall: *input_transition_fall,
            ports: objs_from_db(ports),
        },
        db::Cmd::SetInputTransition {
            value,
            rf,
            mm,
            ports,
        } => sdc::Cmd::SetInputTransition {
            value: *value,
            rf: rf_from_db(*rf),
            mm: mm_from_db(*mm),
            ports: objs_from_db(ports),
        },
        db::Cmd::SetFalsePath { sh, rf, path } => sdc::Cmd::SetFalsePath {
            sh: sh_from_db(*sh),
            rf: rf_from_db(*rf),
            path: path_from_db(path),
        },
        db::Cmd::SetMulticyclePath {
            multiplier,
            sh,
            rf,
            reference,
            path,
        } => sdc::Cmd::SetMulticyclePath {
            multiplier: *multiplier,
            sh: sh.map(sh_from_db),
            rf: rf_from_db(*rf),
            reference: reference.map(se_from_db),
            path: path_from_db(path),
        },
        db::Cmd::SetMaxDelay { value, rf, path } => sdc::Cmd::SetMaxDelay {
            value: *value,
            rf: rf_from_db(*rf),
            path: path_from_db(path),
        },
        other => cmd_from_db_misc(other),
    }
}

fn cmd_from_db_misc(cmd: &db::Cmd) -> sdc::Cmd {
    match cmd {
        db::Cmd::SetIoLatency { value, clock } => sdc::Cmd::SetIoLatency {
            value: *value,
            clock: obj_from_db(clock),
        },
        db::Cmd::SetIdealNetwork {
            no_propagate,
            objects,
        } => sdc::Cmd::SetIdealNetwork {
            no_propagate: *no_propagate,
            objects: objs_from_db(objects),
        },
        db::Cmd::SetMaxTransition {
            value,
            rf,
            path,
            objects,
        } => sdc::Cmd::SetMaxTransition {
            value: *value,
            rf: rf_from_db(*rf),
            path: path_class_from_db(*path),
            objects: objs_from_db(objects),
        },
        db::Cmd::SetMaxCapacitance {
            value,
            path,
            objects,
        } => sdc::Cmd::SetMaxCapacitance {
            value: *value,
            path: path_class_from_db(*path),
            objects: objs_from_db(objects),
        },
        db::Cmd::SetMaxFanout { value, objects } => sdc::Cmd::SetMaxFanout {
            value: *value,
            objects: objs_from_db(objects),
        },
        db::Cmd::SetCaseAnalysis { value, objects } => sdc::Cmd::SetCaseAnalysis {
            value: *value,
            objects: objs_from_db(objects),
        },
        db::Cmd::SetPropagatedClock { objects } => sdc::Cmd::SetPropagatedClock {
            objects: objs_from_db(objects),
        },
        db::Cmd::SetSense {
            kind,
            path,
            clocks,
            clock_leaf,
            pins,
        } => sdc::Cmd::SetSense {
            kind: sense_kind_from_db(*kind),
            path: path_class_from_db(*path),
            clocks: objs_from_db(clocks),
            clock_leaf: *clock_leaf,
            pins: objs_from_db(pins),
        },
        db::Cmd::SetDisableClockGatingCheck { objects } => sdc::Cmd::SetDisableClockGatingCheck {
            objects: objs_from_db(objects),
        },
        db::Cmd::KnownMissing { pattern, reason } => sdc::Cmd::KnownMissing {
            pattern: pattern.clone(),
            reason: reason.clone(),
        },
        db::Cmd::SetLoadOf {
            lib_pin,
            mm,
            kind,
            objects,
        } => sdc::Cmd::SetLoadOf {
            lib_pin: lib_pin.clone(),
            mm: mm_from_db(*mm),
            kind: load_kind_from_db(*kind),
            objects: objs_from_db(objects),
        },
        db::Cmd::SetDontTouch { value, objects } => sdc::Cmd::SetDontTouch {
            value: *value,
            objects: objs_from_db(objects),
        },
        db::Cmd::SetClockTransition {
            value,
            rf,
            mm,
            clocks,
        } => sdc::Cmd::SetClockTransition {
            value: *value,
            rf: rf_from_db(*rf),
            mm: mm_from_db(*mm),
            clocks: objs_from_db(clocks),
        },
        other => cmd_from_db(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_sdc_round_trips_through_db_constraints() {
        let (cmds, diags) = read(craft_testdata::EXAMPLE_SDC.as_bytes(), "example.sdc").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        assert!(
            cmds.len() > 5,
            "expected example commands, got {}",
            cmds.len()
        );

        let stored = db::Constraints {
            files: vec!["example.sdc".to_owned()],
            file_modes: vec![String::new()],
            cmds,
        };
        let written = write(&stored).unwrap();
        assert!(written.diags.is_empty(), "{:?}", written.diags);

        let (reread, diags2) = read(written.text.as_bytes(), "out.sdc").unwrap();
        assert!(diags2.is_empty(), "{diags2:?}");
        assert_eq!(stored.cmds.len(), reread.len());
        let stored2 = db::Constraints {
            files: vec!["out.sdc".to_owned()],
            file_modes: vec![String::new()],
            cmds: reread,
        };
        let written2 = write(&stored2).unwrap();
        assert!(written2.diags.is_empty(), "{:?}", written2.diags);
        assert_eq!(written.text, written2.text);
    }
}
