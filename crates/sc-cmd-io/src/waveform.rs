//! `io.read_waveform`: the switching activity of a simulation, read from a VCD or FST file and
//! matched to the nets of the netlist.
//!
//! The reader is `sc_wave`, the matching and the stored annotation are `sc_power::annotation`,
//! the same matcher as `io.read_saif` (the rules and their order are in its module comment; the
//! waveform input is `annotation/wave.rs`). This module is the command: it opens the file,
//! reads the counted signals under the scope over the window, runs the match, reports every
//! class with its count and first names, checks the share, and stores the annotation in the
//! design under the extension `activity`, where `power.report` finds it. It stores nothing when
//! it fails.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_power::annotation::{Class, Flag, Report, SourceKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::saif::{ClassOut, NetsOut, class_out, flag_out, fold_out};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ReadWaveformCmd));
}

/// The parameters of `io.read_waveform`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadWaveformParams {
    /// The VCD or FST file of a simulation. The format is found from the content of the file,
    /// not from its name.
    pub path: String,
    /// The scope in the file whose subtree is the top of the netlist, with `/` between the
    /// names (`tb/dut`). The names of the signals below it are the names of the nets of the
    /// netlist. An empty scope is the whole file.
    pub scope: String,
    /// The start of the window in ticks of the file (its time scale is in the output). Default
    /// 0. The value at `begin` is the last value at or before it, so a change at `begin` is no
    /// toggle.
    #[serde(default)]
    pub begin: Option<u64>,
    /// The end of the window in ticks of the file. Default the end of the file. Changes after
    /// it are not counted.
    #[serde(default)]
    pub end: Option<u64>,
    /// The least share of the nets of the netlist that the file must annotate, from 0 to 1.
    /// A lower share fails the step (`PWR0086`) and stores nothing. Without it any share is
    /// accepted and the report says which.
    #[serde(default)]
    pub min_annotated_share: Option<f64>,
    /// A file to write the class of every signal bit and every net to, one line each, separated
    /// by tabs: `entry`, the name in the file, the class, the net; and `net`, the hierarchical
    /// name, the class, and for an annotated net the density, probability, `IG` (0), `TG` (0),
    /// the time at X or Z or with no value in ns and the excursions. The file grows with the
    /// file read. Without it nothing is written.
    #[serde(default)]
    pub list_out: Option<String>,
}

/// The signal bits that are matched, by the first rule that found their net.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct WaveMatchedOut {
    /// All matched signal bits that give activity.
    pub total: u64,
    /// The name as the netlist writes it.
    pub name: ClassOut,
    /// A signal in a scope whose net the netlist keeps flat (`a/b`).
    pub flat: ClassOut,
    /// The name of a signal that the file spells as an escaped identifier.
    pub escape: ClassOut,
    /// `base[index]` as a bit of a bus.
    pub bus_bit: ClassOut,
    /// A signal that names an output pin of a cell of the netlist, to the net the pin drives.
    pub driver_pin: ClassOut,
}

/// The signal bits that are not used, though they reach a net or the net would take them.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct WaveUnusableOut {
    /// An earlier usable signal bit owns the net and the values differ.
    pub duplicate: ClassOut,
    /// An earlier usable signal bit owns the net and the values are the same.
    pub duplicate_same: ClassOut,
    /// The bit is at X or Z for the whole window.
    pub all_unknown: ClassOut,
    /// The trace gives the bit no value in the window.
    pub unobserved: ClassOut,
}

/// The window that was read.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct WindowOut {
    /// The start in ticks of the file.
    pub begin: u64,
    /// The end in ticks of the file.
    pub end: u64,
    /// One tick in femtoseconds.
    pub tick_fs: u64,
    /// The length of the window in ns.
    pub duration_ns: f64,
}

/// The output of `io.read_waveform`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct WaveformRead {
    /// The file.
    pub path: String,
    /// The format found from the content: `vcd` or `fst`.
    pub format: String,
    /// The scope.
    pub scope: String,
    /// The window that was read, as the reader resolved it.
    pub window: WindowOut,
    /// The signal bits of the file: the bits of the vector signals, one for each signal of
    /// another kind. Every one is in exactly one of `matched`, `outside_scope`,
    /// `uncounted_kind`, `no_net`, `cell_internal`, `input_pin`, `pin_no_net` and `unusable`.
    pub entries: u64,
    /// The signal bits that give activity to a net.
    pub matched: WaveMatchedOut,
    /// The signal bits of signals not under the scope. They are not read.
    pub outside_scope: ClassOut,
    /// The signals under the scope that are real, string or event signals: the activity counts
    /// bits at 0 and 1 only. One entry each.
    pub uncounted_kind: ClassOut,
    /// The signal bits under the scope that no net of the netlist has the name of.
    pub no_net: ClassOut,
    /// The signal bits inside a cell of the netlist, at any depth, that give no net.
    pub cell_internal: ClassOut,
    /// The signal bits that name an input pin of a cell of the netlist.
    pub input_pin: ClassOut,
    /// The signal bits that name an output pin of a cell of the netlist that drives no net.
    pub pin_no_net: ClassOut,
    /// The signal bits that are not used.
    pub unusable: WaveUnusableOut,
    /// The nets of the netlist.
    pub nets: NetsOut,
    /// The share of the nets that are annotated, from 0 to 1.
    pub annotated_net_share: f64,
    /// The share of the instance pins that sit on annotated nets, from 0 to 1.
    pub annotated_pin_share: f64,
    /// The used signal bits with time at X or Z, or with no value (before the first value, or
    /// with the dump off). The probability leaves this time out.
    pub unknown_time: ClassOut,
    /// The used signal bits with excursions through X or Z that return to the value they left.
    pub excursions: ClassOut,
    /// The used signal bits whose signal has other names (one trace identifier).
    pub aliased: ClassOut,
    /// The used signal bits that are bits of a vector signal.
    pub multi_bit: ClassOut,
    /// The sum of the excursions over the annotated nets.
    pub exc_total: f64,
    /// The time at X or Z or with no value over the annotated nets, in ns.
    pub txz_total_ns: f64,
}

fn out(
    p: &ReadWaveformParams,
    format: &str,
    w: sc_power::annotation::Window,
    r: &Report,
) -> WaveformRead {
    WaveformRead {
        path: p.path.clone(),
        format: format.to_owned(),
        scope: p.scope.clone(),
        window: WindowOut {
            begin: w.begin,
            end: w.end,
            tick_fs: w.unit_fs,
            duration_ns: r.duration_ns,
        },
        entries: r.entries,
        matched: WaveMatchedOut {
            total: r.annotated,
            name: class_out(r, Class::Name),
            flat: class_out(r, Class::Flat),
            escape: class_out(r, Class::Escape),
            bus_bit: class_out(r, Class::BusBit),
            driver_pin: class_out(r, Class::DriverPin),
        },
        outside_scope: class_out(r, Class::Outside),
        uncounted_kind: class_out(r, Class::Uncounted),
        no_net: class_out(r, Class::NoNet),
        cell_internal: class_out(r, Class::CellInternal),
        input_pin: class_out(r, Class::InputPin),
        pin_no_net: class_out(r, Class::PinNoNet),
        unusable: WaveUnusableOut {
            duplicate: class_out(r, Class::DuplicateDiff),
            duplicate_same: class_out(r, Class::DuplicateSame),
            all_unknown: class_out(r, Class::AllUnknown),
            unobserved: class_out(r, Class::Unobserved),
        },
        nets: NetsOut {
            total: r.nets,
            annotated: r.annotated,
            joined: fold_out(&r.joined),
            unusable: fold_out(&r.unusable),
            no_entry: fold_out(&r.no_entry),
            shared_name: fold_out(&r.shared_name),
            supply: fold_out(&r.supply),
        },
        annotated_net_share: r.net_share(),
        annotated_pin_share: r.pin_share(),
        unknown_time: flag_out(r, Flag::UnknownTime),
        excursions: flag_out(r, Flag::Excursions),
        aliased: flag_out(r, Flag::Alias),
        multi_bit: flag_out(r, Flag::MultiBit),
        exc_total: r.exc_total,
        txz_total_ns: r.txz_total_ns,
    }
}

/// The counts as metrics: `waveform.entries`, `waveform.matched.<rule>`, `waveform.<class>`,
/// `waveform.nets.<class>` and the shares.
fn metrics(ctx: &mut Ctx, r: &Report) {
    let mut m = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts of entries are far below 2^52"
    )]
    let n = |v: u64| v as f64;
    m("waveform.entries", n(r.entries));
    for c in Class::ALL
        .into_iter()
        .filter(|c| c.reachable(SourceKind::Waveform))
    {
        let key = c.name().replace(':', ".");
        m(&format!("waveform.{key}"), n(r.class(c).count));
    }
    m("waveform.nets.total", n(r.nets));
    m("waveform.nets.annotated", n(r.annotated));
    m("waveform.nets.joined", n(r.joined.count));
    m("waveform.nets.unusable", n(r.unusable.count));
    m("waveform.nets.no_entry", n(r.no_entry.count));
    m("waveform.nets.shared_name", n(r.shared_name.count));
    m("waveform.nets.supply", n(r.supply.count));
    m("waveform.annotated_net_share", r.net_share());
    m("waveform.annotated_pin_share", r.pin_share());
    m("waveform.unknown_time", n(r.flag(Flag::UnknownTime).count));
    m("waveform.unknown_time_ns", r.txz_total_ns);
    m("waveform.excursions", n(r.flag(Flag::Excursions).count));
    m("waveform.excursions_total", r.exc_total);
    m("waveform.aliased", n(r.flag(Flag::Alias).count));
    m("waveform.multi_bit", n(r.flag(Flag::MultiBit).count));
}

struct ReadWaveformCmd;

impl Command<Ctx> for ReadWaveformCmd {
    type Params = ReadWaveformParams;
    type Output = WaveformRead;

    /// Keeps the power intent: it stores an activity annotation; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_waveform",
            "Read the switching activity of a simulation from a VCD or FST file",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Reads a VCD or FST file of a gate-level simulation of the netlist and matches its signals to the nets of the design, with the matcher of `io.read_saif`. `power.report` then uses the measured activity of the matched nets and propagates the rest from them. The format is found from the content of the file.\n\n\
            `scope` is the scope of the file whose subtree is the top of the netlist, with `/` between the names. The window is `[begin, end]` in ticks of the file (the time scale is in the output); a change at `end` is counted, a change after it is not, and the value at `begin` is the last value at or before it. The nets are every net of every module below the top, with the hierarchical name (the instances, then the net). Every signal bit of the file (each bit of a vector signal, one entry for any other signal) ends in exactly one class, and every net of the design in exactly one class; each is counted and keeps its first names, and none is left out without a count.\n\n\
            Signals not under the scope are `PWR0067` and are not read. Signals under the scope that are real, string or event signals are `PWR0076`. The bits of the others are matched to nets by the first of these rules: the name (label `escape` when the file spells the name as an escaped identifier, else `flat` when the signal is in a scope and the netlist keeps the net name flat, else `name`), `bus_bit` (`base[index]` is bit `index` of the bus `base`) and `driver_pin` (a signal in the scope of a cell of the netlist that names an output pin of the cell; the net the pin drives). The matched bits are `PWR0066`. Bits with no net are `PWR0068` (a name that the netlist reader dropped when an `assign` joined two nets is one), bits inside a cell that give no net `PWR0069`, input pins of cells `PWR0070`, output pins that drive no net `PWR0071`. The first usable bit of the walk (the scopes in the order of the file, the signals of a scope in the order of the file, a vector from its least significant bit) owns a net; later usable bits are duplicates, with other values `PWR0072` and with the same values `PWR0073`. A bit is not used when it is at X or Z for the whole window (`PWR0074`) or has no value in the window, because its first value is after the window, the dump is off, or the trace does not cover the window (`PWR0075`); an unusable bit never owns a net, and its net takes propagation. Nets with no signal take propagation from the annotated nets (`PWR0077`), nets with no signal that a module boundary joins to an annotated net take its activity (`PWR0079`), and nets that share a name with an earlier net cannot take a signal (`PWR0078`). Supply nets need no signal, carry no activity and are left out of the share (`PWR0080`).\n\n\
            The density of a net is its toggles over the window in ns. A toggle is a change from 0 to 1 or from 1 to 0, also across X or Z (0, X, 1 is one toggle); a change in the window that comes after a dump off or before the first value is no toggle. The probability is `T1 / (T0 + T1)`. Time at X or Z, and time with no value (before the first value, or while the dump is off), is counted per net and in total (`PWR0081`) and left out of the probability; unobserved time is not X time. Excursions through X or Z that return to the value they left (0, X, 0) are no toggles; they are kept per net and counted (`PWR0082`), and they are not glitches. Names that share one trace identifier (`PWR0083`) and bits of vector signals (`PWR0084`) are counted too.\n\n\
            The output gives the window, the counts, the share of the nets and of the instance pins that are annotated, the totals, and the first names of each class; `list_out` writes every signal bit and net to a file. The counts are metrics `waveform.*`. A file that gives activity to no net is an error (`PWR0085`). `min_annotated_share` fails the step below that share (`PWR0086`); without it a share below one half is a warning (`PWR0087`). A scope with no bit vector signal (`PWR0088`), a window of no length (`PWR0089`), a file without a usable time scale (`PWR0090`) and a design with a module of two instances (`PWR0091`) are errors. A failed read stores nothing; a read replaces the annotation stored before, of either source, and says so (`PWR0098`). Entries in a class the source cannot reach are a fault of the program and fail the step (`PWR0099`).\n\n\
            The annotation names nets and keeps a fingerprint of the netlist, so a netlist edit leaves it as it is, and `power.report` says that the netlist changed (`PWR0095`) and counts the names that are not nets any more (`PWR0094`).",
        )
        .with_examples(const { &[
            Example::flow(
                "Read the activity of a simulation",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "activity"
command = "io.read_waveform"
params = { path = "crates/sc-app/help/data/flat.vcd", scope = "top", min_annotated_share = 0.4 }
"#,
            ),
        ]})
        .with_see_also(&["power.report", "io.read_saif", "io.read_spef"])
        .with_diagnostics(&[
             "WAV0101", "WAV0102", "WAV0103", "WAV0104", "WAV0106", "WAV0107", "WAV0108",
             "WAV0109", "WAV0110", "WAV0111", "WAV0112", "WAV0113", "WAV0114", "WAV0115",
             "WAV0116", "WAV0117", "WAV0119", "WAV0123", "WAV0124", "WAV0126", "WAV0127",
             "WAV0128", "WAV0129", "WAV0130", "WAV0131", "WAV0132", "WAV0133", "WAV0134",
             "WAV0135", "WAV0136", "WAV0137", "WAV0138", "WAV0139", "WAV0140", "WAV0141",
             "WAV0142", "WAV0143", "WAV0144", "WAV0145", "WAV0146", "WAV0147", "WAV0148",
             "WAV0149", "WAV0151", "PWR0066", "PWR0067", "PWR0068", "PWR0069", "PWR0070",
             "PWR0071", "PWR0072", "PWR0073", "PWR0074", "PWR0075", "PWR0076", "PWR0077",
             "PWR0078", "PWR0079", "PWR0080", "PWR0081", "PWR0082", "PWR0083", "PWR0084",
             "PWR0085", "PWR0086", "PWR0087", "PWR0088", "PWR0089", "PWR0090", "PWR0091",
             "PWR0092", "PWR0093", "PWR0098", "PWR0099",
        ])
        .with_plain_strings(&[
            "path",
            "format",
            "scope",
            "list_out",
            "matched.name.first[]",
            "matched.flat.first[]",
            "matched.escape.first[]",
            "matched.bus_bit.first[]",
            "matched.driver_pin.first[]",
            "outside_scope.first[]",
            "uncounted_kind.first[]",
            "no_net.first[]",
            "cell_internal.first[]",
            "input_pin.first[]",
            "pin_no_net.first[]",
            "unusable.duplicate.first[]",
            "unusable.duplicate_same.first[]",
            "unusable.all_unknown.first[]",
            "unusable.unobserved.first[]",
            "nets.joined.first[]",
            "nets.unusable.first[]",
            "nets.no_entry.first[]",
            "nets.shared_name.first[]",
            "nets.supply.first[]",
            "unknown_time.first[]",
            "excursions.first[]",
            "aliased.first[]",
            "multi_bit.first[]",
        ])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ReadWaveformParams) -> Result<WaveformRead, Diagnostic> {
        if let Some(m) = p.min_annotated_share
            && !(0.0..=1.0).contains(&m)
        {
            return Err(Diagnostic::new(
                sc_power::codes::WAVE_BAD_SHARE,
                format!("min_annotated_share {m} is not a number from 0 to 1"),
            ));
        }
        let wave = sc_wave::Wave::open(&p.path)?;
        let format = match wave.format() {
            sc_wave::Format::Vcd => "vcd",
            sc_wave::Format::Fst => "fst",
        };
        let snap = ctx.db.snapshot();
        let m = sc_power::annotation::annotate_wave(
            &wave,
            &p.scope,
            p.begin,
            p.end,
            &p.path,
            &snap.design,
            p.list_out.is_some(),
        )?;
        for n in &m.notes {
            ctx.env.emit(n.clone());
        }
        let matched = m.matched;
        let report = &matched.report;
        for n in report.notes() {
            ctx.env.emit(n);
        }
        metrics(ctx, report);
        if let Some(path) = &p.list_out {
            let mut text = String::with_capacity(matched.list.iter().map(|l| l.len() + 1).sum());
            for l in &matched.list {
                text.push_str(l);
                text.push('\n');
            }
            std::fs::write(path, text).map_err(|e| {
                Diagnostic::new(
                    sc_power::codes::WAVE_LIST_OUT,
                    format!("cannot write {path}: {e}"),
                )
            })?;
        }
        if let Some(w) =
            sc_power::annotation::check_share(report, &p.path, &p.scope, p.min_annotated_share)?
        {
            ctx.env.emit(w);
        }
        let result = out(&p, format, m.window, report);
        let replaced = sc_power::annotation::replaced_note(&snap.design, report.kind, &p.path);
        let mut t = ctx.db.begin();
        match t.set_extension(Arc::new(matched.annotation)) {
            Ok(()) => {
                let _ = t.commit("io.read_waveform");
                // The note comes after the commit: a read that did not replace says nothing.
                if let Some(n) = replaced {
                    ctx.env.emit(n);
                }
                Ok(result)
            }
            Err(e) => {
                drop(t);
                Err(e.into())
            }
        }
    }
}
