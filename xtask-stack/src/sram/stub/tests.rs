use super::*;

fn tech() -> Tech {
    Tech {
        site_w: 460,
        row_h: 2720,
        vertical: (920, 460),
        horizontal: (680, 340),
    }
}

fn port(name: &str, dir: PortDir, width: u32) -> StubPort {
    StubPort {
        name: name.to_owned(),
        dir,
        width,
    }
}

fn spec() -> StubSpec {
    StubSpec {
        reason: "test".to_owned(),
        fixed_um2: 1000.0,
        per_bit_um2: 0.5,
        bits: vec!["param:W".to_owned(), "pow2:a_i".to_owned()],
        leakage_mw: 0.001,
        clock: Some("clk_i".to_owned()),
        more_clocks: Vec::new(),
        setup_ns: Some(0.1),
        hold_ns: Some(0.05),
        clk_to_out_ns: Some(0.8),
        through: Vec::new(),
        reads: Vec::new(),
    }
}

fn ports() -> Vec<StubPort> {
    vec![
        port("clk_i", PortDir::In, 1),
        port("a_i", PortDir::In, 4),
        port("d_i", PortDir::In, 8),
        port("q_o", PortDir::Out, 8),
        port("pad_io", PortDir::InOut, 1),
    ]
}

fn make(spec: &StubSpec, ports: &[StubPort]) -> Result<StubViews> {
    let params = [("W".to_owned(), "32'd8".to_owned())];
    generate_stub(
        "cell_a",
        spec,
        ports,
        &params,
        &Profile::builtin(),
        &tech(),
        ("vccd1", "vssd1"),
    )
}

/// The `PIN` names of a LEF text with their directions, without the supply pins.
fn lef_pins(lef: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut name = None;
    for l in lef.lines().map(str::trim) {
        if let Some(n) = l.strip_prefix("PIN ") {
            name = Some(n.to_owned());
        } else if let (Some(d), Some(n)) = (l.strip_prefix("DIRECTION "), &name) {
            out.push((n.clone(), d.trim_end_matches(" ;").to_owned()));
            name = None;
        }
    }
    out.retain(|(n, _)| n != "vccd1" && n != "vssd1");
    out
}

#[test]
fn the_pins_are_the_ports_bit_by_bit() {
    let v = make(&spec(), &ports()).unwrap();
    let mut want: Vec<(String, String)> = vec![("clk_i".into(), "INPUT".into())];
    want.extend((0..4).map(|k| (format!("a_i[{k}]"), "INPUT".to_owned())));
    want.extend((0..8).map(|k| (format!("d_i[{k}]"), "INPUT".to_owned())));
    want.extend((0..8).map(|k| (format!("q_o[{k}]"), "OUTPUT".to_owned())));
    want.push(("pad_io".into(), "INOUT".into()));
    let mut got = lef_pins(&v.lef);
    got.sort();
    want.sort();
    assert_eq!(got, want);
    // The Liberty file has a bus for each vector, a pin for a bit, and the inout direction.
    for needle in [
        "bus (d_i)",
        "bus_type : t8 ;",
        "pin (d_i[7:0])",
        "bus (a_i)",
        "pin (a_i[3:0])",
        "bus (q_o)",
        "pin (clk_i)",
        "clock : true ;",
        "pin (pad_io)",
        "direction : inout ;",
        "type (t4)",
        "type (t8)",
    ] {
        assert!(v.lib.contains(needle), "{needle}: {}", v.lib);
    }
    // The timing is the data: setup and hold on the inputs, clock to output on the outputs.
    assert!(v.lib.contains("timing_type : setup_rising ;"), "{}", v.lib);
    assert!(v.lib.contains("timing_type : hold_rising ;"));
    assert!(v.lib.contains("\"0.8, 0.8, 0.8\""), "{}", v.lib);
    assert!(v.lib.contains("\"0.1\""));
    // 8 * 16 stored bits at 0.5 um2 and 1000 um2: at least that area, and the LEF is not smaller.
    assert!(v.summary.contains("128 bits"), "{}", v.summary);
}

/// The inputs that an output reads in the same step go into the view as the attribute that the loop
/// check of the equivalence check reads, and a wrong entry is refused.
#[test]
fn the_inputs_that_an_output_reads_are_in_the_view() {
    let entry = |outputs: &[&str], inputs: &[&str]| StubReads {
        outputs: outputs.iter().map(|s| (*s).to_owned()).collect(),
        inputs: inputs.iter().map(|s| (*s).to_owned()).collect(),
    };
    let ports = [
        port("clk_i", PortDir::In, 1),
        port("rst_ni", PortDir::In, 1),
        port("d_i", PortDir::In, 8),
        port("free_o", PortDir::Out, 4),
        port("q_o", PortDir::Out, 1),
        port("any_o", PortDir::Out, 1),
    ];
    let with = |reads: Vec<StubReads>| {
        let s = StubSpec {
            bits: Vec::new(),
            per_bit_um2: 0.0,
            clock: None,
            setup_ns: None,
            hold_ns: None,
            clk_to_out_ns: None,
            reads,
            ..spec()
        };
        make(&s, &ports)
    };
    assert!(!with(Vec::new()).unwrap().lib.contains("sc_comb_inputs"));
    let lib = with(vec![
        entry(&["free_o"], &[]),
        entry(&["q_o"], &["rst_ni", "d_i"]),
    ])
    .unwrap()
    .lib;
    let (read, diags) = craft_liberty::read(lib.as_bytes(), "t.lib").unwrap();
    assert!(
        !diags.iter().any(|d| d.message.contains("sc_comb_inputs")),
        "{diags:?}"
    );
    let cell = &read.cells[0];
    let of = |n: &str| {
        let p = cell.pins.iter().chain(cell.buses.iter().map(|b| &b.attrs));
        let p = p.into_iter().find(|p| p.name == n).unwrap();
        p.comb_inputs.as_ref().map(|v| v.value.clone())
    };
    assert_eq!(of("free_o").as_deref(), Some(""));
    assert_eq!(of("q_o").as_deref(), Some("rst_ni d_i"));
    assert_eq!(of("any_o"), None);

    let error = |r: Vec<StubReads>| with(r).unwrap_err().to_string();
    for (reads, want) in [
        (vec![entry(&[], &["d_i"])], "names no output"),
        (
            vec![entry(&["d_i"], &[])],
            "`d_i`, which is not an output port",
        ),
        (
            vec![entry(&["q_o"], &["any_o"])],
            "`any_o`, which is not an input port",
        ),
        (
            vec![entry(&["q_o"], &[]), entry(&["q_o"], &[])],
            "the output `q_o` twice",
        ),
    ] {
        let e = error(reads);
        assert!(e.contains(want), "{e}");
    }
    let arc = StubSpec {
        through: vec![StubArc {
            from: "rst_ni".to_owned(),
            to: "q_o".to_owned(),
            delay_ns: 1.0,
        }],
        reads: vec![entry(&["q_o"], &["d_i"])],
        ..spec()
    };
    let e = make(&arc, &[&ports[..], &[port("a_i", PortDir::In, 4)]].concat()).unwrap_err();
    assert!(e.to_string().contains("lacks `rst_ni`"), "{e}");
}

#[test]
fn a_width_that_comes_from_a_parameter_changes_the_pins_and_the_bits() {
    let mut p = ports();
    p[3].width = 16;
    let v = make(&spec(), &p).unwrap();
    assert_eq!(
        lef_pins(&v.lef)
            .iter()
            .filter(|(n, _)| n.starts_with("q_o["))
            .count(),
        16
    );
    assert!(v.lib.contains("pin (q_o[15:0])"));
    // The bits are 2^4 words (the address port) times the parameter W = 8.
    assert_eq!(
        spec()
            .stored_bits(&[("W".into(), "32'd8".into())], &p)
            .unwrap(),
        128
    );
    assert_eq!(
        spec().stored_bits(&[("W".into(), "5".into())], &p).unwrap(),
        80
    );
}

#[test]
fn a_bus_of_single_bit_ports_gives_the_words_and_the_width() {
    let mut p = vec![port("CLK", PortDir::In, 1), port("RE", PortDir::In, 1)];
    for i in 0..7 {
        p.push(port(&format!("RADR_{i}"), PortDir::In, 1));
    }
    for i in 0..11 {
        p.push(port(&format!("WD_{i}"), PortDir::In, 1));
    }
    let mut s = spec();
    s.bits = vec!["pow2count:RADR_".to_owned(), "count:WD_".to_owned()];
    assert_eq!(s.stored_bits(&[], &p).unwrap(), 128 * 11);
    // A name that only starts with the prefix, or no port at all, is not a bus.
    s.bits = vec!["count:R".to_owned()];
    assert!(s.stored_bits(&[], &p).is_err());
    s.bits = vec!["count:NOPE_".to_owned()];
    let e = s.stored_bits(&[], &p).unwrap_err().to_string();
    assert_eq!(e, "bits factor: the module has no port `NOPE_` and digits");
}

#[test]
fn a_cell_without_a_clock_has_no_arcs() {
    let mut s = spec();
    s.clock = None;
    s.setup_ns = None;
    s.hold_ns = None;
    s.clk_to_out_ns = None;
    s.bits.clear();
    s.per_bit_um2 = 0.0;
    let v = make(&s, &ports()).unwrap();
    assert!(!v.lib.contains("timing ()"), "{}", v.lib);
    assert!(!v.lib.contains("clock : true"));
    assert!(v.summary.contains("0 bits"));
}

#[test]
fn a_missing_or_wrong_value_is_an_error_with_its_message() {
    let t = "reason = \"r\"\nfixed_um2 = 1.0\nper_bit_um2 = 0.0\nbits = []\nleakage_mw = 0.0\n";
    assert!(toml::from_str::<StubSpec>(t).is_ok());
    for key in ["reason", "fixed_um2", "per_bit_um2", "bits", "leakage_mw"] {
        let cut = t
            .lines()
            .filter(|l| !l.starts_with(key))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let e = toml::from_str::<StubSpec>(&cut).unwrap_err().to_string();
        assert!(e.contains(&format!("missing field `{key}`")), "{key}: {e}");
    }
    assert!(toml::from_str::<StubSpec>(&format!("{t}extra = 1\n")).is_err());
    let mut s = spec();
    s.hold_ns = None;
    assert_eq!(
        make(&s, &ports()).unwrap_err().to_string(),
        "a stub with the clock `clk_i` has no hold_ns"
    );
    let mut s = spec();
    s.clock = None;
    assert_eq!(
        make(&s, &ports()).unwrap_err().to_string(),
        "a stub without a clock has setup_ns, hold_ns or clk_to_out_ns"
    );
    let mut s = spec();
    s.reason = " ".into();
    assert_eq!(
        make(&s, &ports()).unwrap_err().to_string(),
        "a stub has no reason"
    );
    let mut s = spec();
    s.fixed_um2 = -1.0;
    assert!(
        make(&s, &ports())
            .unwrap_err()
            .to_string()
            .contains("fixed_um2")
    );
    let mut s = spec();
    s.clock = Some("nope".into());
    assert_eq!(
        make(&s, &ports()).unwrap_err().to_string(),
        "cell_a: the clock `nope` is not a port"
    );
    let mut s = spec();
    s.clock = Some("d_i".into());
    assert_eq!(
        make(&s, &ports()).unwrap_err().to_string(),
        "cell_a: the clock `d_i` is not a one-bit input"
    );
    let mut s = spec();
    s.bits = vec!["param:Q".into()];
    assert_eq!(
        make(&s, &ports()).unwrap_err().to_string(),
        "bits factor: the module has no parameter `Q` (it has: W)"
    );
    let mut s = spec();
    s.bits = vec!["rows:a_i".into()];
    assert!(
        make(&s, &ports())
            .unwrap_err()
            .to_string()
            .contains("not param:NAME")
    );
}

#[test]
fn the_views_are_the_same_bytes_twice_and_follow_the_data() {
    let a = make(&spec(), &ports()).unwrap();
    let b = make(&spec(), &ports()).unwrap();
    assert_eq!(a, b);
    let mut s = spec();
    s.clk_to_out_ns = Some(0.9);
    assert_ne!(make(&s, &ports()).unwrap().lib, a.lib);
}

#[test]
fn many_pins_make_the_macro_bigger_than_the_area_asks_for() {
    let mut s = spec();
    s.fixed_um2 = 1.0;
    s.per_bit_um2 = 0.0;
    s.bits.clear();
    let p = vec![
        port("clk_i", PortDir::In, 1),
        port("q_o", PortDir::Out, 400),
    ];
    let v = make(&s, &p).unwrap();
    assert_eq!(lef_pins(&v.lef).len(), 401);
    let area: f64 = v
        .summary
        .split("area ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(area > 1000.0, "{}", v.summary);
}

#[test]
fn integers_are_read_as_slang_prints_them() {
    assert_eq!(parse_int("256").unwrap(), 256);
    assert_eq!(parse_int("32'd256").unwrap(), 256);
    assert_eq!(parse_int("8'h1f").unwrap(), 31);
    assert_eq!(parse_int("4'b1_01").unwrap(), 5);
    assert_eq!(parse_int("32'sd7").unwrap(), 7);
    assert!(parse_int("\"x\"").is_err());
    assert!(parse_int("32'dx").is_err());
}

/// The combinational arcs of the spec end at their pins: one `timing` group with the related
/// pin, positive unate, and the delay in every table value.
#[test]
fn a_through_arc_is_a_combinational_arc_of_the_pin_it_ends_at() {
    let mut s = spec();
    s.clock = None;
    s.setup_ns = None;
    s.hold_ns = None;
    s.clk_to_out_ns = None;
    s.through = vec![
        StubArc {
            from: "pad_io".to_owned(),
            to: "x_o".to_owned(),
            delay_ns: 1.25,
        },
        StubArc {
            from: "e_i".to_owned(),
            to: "pad_io".to_owned(),
            delay_ns: 0.5,
        },
    ];
    let mut p = vec![
        port("pad_io", PortDir::InOut, 1),
        port("e_i", PortDir::In, 1),
        port("x_o", PortDir::Out, 1),
    ];
    p.push(port("a_i", PortDir::In, 4));
    let lib = make(&s, &p).unwrap().lib;
    let group = |pin: &str| {
        let at = lib.find(&format!("pin ({pin})")).unwrap();
        let rest = &lib[at..];
        let end = rest.find("\n    }").unwrap();
        rest[..end].to_owned()
    };
    let x = group("x_o");
    assert!(x.contains("related_pin : \"pad_io\""), "{x}");
    assert!(x.contains("timing_type : combinational"), "{x}");
    assert!(x.contains("timing_sense : positive_unate"), "{x}");
    assert!(x.contains("1.25, 1.25, 1.25"), "{x}");
    let pad = group("pad_io");
    assert!(pad.contains("related_pin : \"e_i\""), "{pad}");
    assert!(pad.contains("0.5, 0.5, 0.5"), "{pad}");
    // A pin that no arc ends at has none.
    assert!(!group("e_i").contains("related_pin"));
}

#[test]
fn a_through_arc_that_does_not_fit_is_an_error_with_its_message() {
    let ports = || {
        vec![
            port("clk_i", PortDir::In, 1),
            port("a_i", PortDir::In, 4),
            port("d_i", PortDir::In, 8),
            port("q_o", PortDir::Out, 8),
            port("pad_io", PortDir::InOut, 1),
            port("e_i", PortDir::In, 1),
            port("x_o", PortDir::Out, 1),
        ]
    };
    let arc = |from: &str, to: &str, delay_ns: f64| {
        let mut s = spec();
        s.through = vec![StubArc {
            from: from.to_owned(),
            to: to.to_owned(),
            delay_ns,
        }];
        make(&s, &ports()).unwrap_err().to_string()
    };
    assert!(arc("nope", "x_o", 1.0).contains("the arc names `nope`, which is not a port"));
    assert!(arc("x_o", "e_i", 1.0).contains("must go from a one-bit input"));
    assert!(arc("a_i", "x_o", 1.0).contains("must go from a one-bit input"));
    assert!(arc("e_i", "q_o", 1.0).contains("must go from a one-bit input"));
    assert!(arc("e_i", "x_o", -1.0).contains("not a number from 0 up"));
    assert!(arc("e_i", "x_o", f64::NAN).contains("not a number from 0 up"));
}

/// The library of a stub view gives the supply voltage (`nom_voltage`) with its unit, so that
/// `power.report` finds it in the library `siliconcraft` builds (`PWR0017` otherwise).
#[test]
fn the_library_gives_the_supply_voltage_with_its_unit() {
    let v = make(&spec(), &ports()).unwrap();
    assert!(v.lib.contains("voltage_unit : \"1V\" ;"), "{}", v.lib);
    assert!(v.lib.contains("nom_voltage : 1.8 ;"), "{}", v.lib);
    let at = |k: &str| v.lib.find(k).unwrap_or_else(|| panic!("no {k}"));
    assert!(at("voltage_map (") < at("nom_voltage"), "{}", v.lib);
}
