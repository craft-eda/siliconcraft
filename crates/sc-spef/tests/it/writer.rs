use sc_spef::{
    NetWriter, Spef, SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, SpefPartner,
    write_spef, write_spef_string,
};

fn header(name_map: bool) -> SpefHeader {
    SpefHeader {
        design: "top".to_owned(),
        name_map,
        ports: vec![
            ("a".to_owned(), SpefDir::Input),
            ("y".to_owned(), SpefDir::Output),
        ],
    }
}

fn pin(inst: &str, pin: &str) -> SpefNode {
    SpefNode::Pin {
        inst: inst.to_owned(),
        pin: pin.to_owned(),
    }
}

fn ground(a: SpefNode, ff: f64) -> SpefCap {
    SpefCap { a, b: None, ff }
}

/// Net `n1` from port `a` through one resistor to pin `u0:A`.
fn two_pin_net() -> SpefNet {
    SpefNet {
        name: "n1".to_owned(),
        bit: None,
        escaped: false,
        conns: vec![
            SpefConn::Port {
                name: "a".to_owned(),
                dir: SpefDir::Input,
                xy: None,
            },
            SpefConn::Pin {
                inst: "u0".to_owned(),
                pin: "A".to_owned(),
                dir: SpefDir::Input,
                xy: None,
                cell: Some("sky130_fd_sc_hd__buf_1".to_owned()),
            },
        ],
        caps: vec![
            ground(SpefNode::Internal(1), 1.25),
            ground(pin("u0", "A"), 2.25),
        ],
        res: vec![(SpefNode::Port("a".to_owned()), SpefNode::Internal(1), 0.5)],
    }
}

const HEAD: &str = "*SPEF \"ieee 1481-1999\"\n*DESIGN \"top\"\n\
    *DATE \"1970-01-01 00:00:00\"\n*VENDOR \"SiliconCraft\"\n*PROGRAM \"SiliconCraft\"\n\
    *VERSION \"1.0\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\" \"PIN_CAP NONE\"\n*DIVIDER /\n\
    *DELIMITER :\n*BUS_DELIMITER []\n*T_UNIT 1 PS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n\
    *L_UNIT 1 HENRY\n";

/// The exact text of a net with ground capacitors only, with and without a name map.
#[test]
fn writer_golden_bytes() {
    let text = write_spef_string(&header(false), &[two_pin_net()]).unwrap();
    let want = format!(
        "{HEAD}\n*PORTS\na I\ny O\n\n*D_NET n1 3.5\n*CONN\n*P a I\n\
         *I u0:A I *D sky130_fd_sc_hd__buf_1\n*CAP\n1 n1:1 1.25\n2 u0:A 2.25\n\
         *RES\n1 a n1:1 0.5\n*END\n"
    );
    assert_eq!(text, want);

    let mut net = two_pin_net();
    net.conns[0] = SpefConn::Port {
        name: "a".to_owned(),
        dir: SpefDir::Input,
        xy: Some((1.5, -0.0)),
    };
    let text = write_spef_string(&header(true), &[net]).unwrap();
    let want = format!(
        "{HEAD}\n*NAME_MAP\n*1 n1\n*2 u0\n\n*PORTS\na I\ny O\n\n*D_NET *1 3.5\n*CONN\n\
         *P a I *C 1.5 0\n*I *2:A I *D sky130_fd_sc_hd__buf_1\n*CAP\n1 *1:1 1.25\n2 *2:A 2.25\n\
         *RES\n1 a *1:1 0.5\n*END\n"
    );
    assert_eq!(text, want);
}

#[test]
fn pin_coordinates_both_direction_and_escaped_names() {
    let net = SpefNet {
        name: "bus".to_owned(),
        bit: Some(3),
        escaped: false,
        conns: vec![SpefConn::Pin {
            inst: "u[1]/x.y".to_owned(),
            pin: "A[0]".to_owned(),
            dir: SpefDir::Both,
            xy: Some((0.1, 2.0)),
            cell: Some("c-1".to_owned()),
        }],
        caps: vec![ground(SpefNode::Internal(7), 1.0)],
        res: vec![],
    };
    let h = SpefHeader {
        ports: vec![("p q".to_owned(), SpefDir::Input)],
        ..header(false)
    };
    let text = write_spef_string(&h, &[net]).unwrap();
    let want = format!(
        "{HEAD}\n*PORTS\np\\ q I\n\n*D_NET bus[3] 1\n*CONN\n\
         *I u\\[1\\]/x\\.y:A[0] B *C 0.1 2 *D c\\-1\n*CAP\n1 bus[3]:7 1\n*END\n"
    );
    assert_eq!(text, want);
}

#[test]
fn coupling_cap_is_written_in_cap_section() {
    let mut net = two_pin_net();
    net.caps.push(SpefCap {
        a: pin("u0", "A"),
        b: Some(SpefPartner::Pin {
            inst: "u1".to_owned(),
            pin: "Z".to_owned(),
        }),
        ff: 0.75,
    });
    let text = write_spef_string(&header(false), std::slice::from_ref(&net)).unwrap();
    // The total counts the coupling capacitor; the partner is written like a pin.
    assert!(text.contains("\n*D_NET n1 4.25\n"), "{text}");
    assert!(
        text.contains("*CAP\n1 n1:1 1.25\n2 u0:A 2.25\n3 u0:A u1:Z 0.75\n*RES\n"),
        "{text}"
    );
    // With the name map the partner instance gets an id of its own.
    let text = write_spef_string(&header(true), &[net]).unwrap();
    assert!(text.contains("\n*2 u0\n*3 u1\n"), "{text}");
    assert!(text.contains("\n3 *2:A *3:Z 0.75\n"), "{text}");
}

fn other_net() -> SpefNet {
    SpefNet {
        name: "n2".to_owned(),
        bit: None,
        escaped: false,
        conns: vec![],
        caps: vec![ground(SpefNode::Internal(4), 1.0)],
        res: vec![],
    }
}

#[test]
fn coupling_cap_to_an_internal_node_of_another_net() {
    let mut net = two_pin_net();
    net.caps.push(SpefCap {
        a: SpefNode::Internal(1),
        b: Some(SpefPartner::Node {
            net: "n2".to_owned(),
            bit: None,
            n: 4,
        }),
        ff: 0.5,
    });
    let nets = [net, other_net()];
    let text = write_spef_string(&header(false), &nets).unwrap();
    assert!(text.contains("\n3 n1:1 n2:4 0.5\n"), "{text}");
    let text = write_spef_string(&header(true), &nets).unwrap();
    assert!(text.contains("\n3 *1:1 *2:4 0.5\n"), "{text}");
}

#[test]
fn errors_have_their_codes_and_write_nothing() {
    let err = |nets: &[SpefNet]| {
        let mut out = Vec::new();
        let d = write_spef(&header(false), nets, &mut out).unwrap_err();
        assert_eq!(out.len(), 0);
        (d.code().as_str().to_owned(), d.message)
    };
    let mut n = two_pin_net();
    n.name = String::new();
    assert_eq!(err(&[n]).0, "SPF0001");
    let mut n = two_pin_net();
    n.caps[0].ff = f64::NAN;
    assert_eq!(err(&[n]).0, "SPF0002");
    let (c, m) = err(&[two_pin_net(), two_pin_net()]);
    assert_eq!(c, "SPF0003");
    assert_eq!(
        m,
        "the net name \"n1\" is used by the nets 1 and 2 (counted from 1)"
    );
    let mut n = two_pin_net();
    n.caps[0].a = pin("zz", "A");
    let (c, m) = err(&[n]);
    assert_eq!(c, "SPF0004");
    assert!(m.contains("\"zz\"") && m.contains("\"n1\""), "{m}");
    // `u0` with a pin named by digits has the text of the internal node `n1:1`.
    let mut n = two_pin_net();
    n.name = "u0".to_owned();
    n.conns[1] = SpefConn::Pin {
        inst: "u0".to_owned(),
        pin: "1".to_owned(),
        dir: SpefDir::Input,
        xy: None,
        cell: Some("c".to_owned()),
    };
    n.caps[1].a = pin("u0", "1");
    let (c, m) = err(&[n]);
    assert_eq!(c, "SPF0005");
    assert!(m.contains("\"u0\"") && m.contains("\"1\""), "{m}");
    for (v, why) in [
        (-1.0, "-1"),
        (2e12, "2000000000000"),
        (1e-13, "0.0000000000001"),
    ] {
        let mut n = two_pin_net();
        n.caps = vec![ground(SpefNode::Internal(1), v)];
        let (c, m) = err(&[n]);
        assert_eq!(c, "SPF0006", "{v}");
        assert!(m.contains("capacitance") && m.contains(why), "{m}");
    }
}

#[test]
fn an_unknown_partner_net_is_spf0008() {
    let mut net = two_pin_net();
    net.caps.push(SpefCap {
        a: SpefNode::Internal(1),
        b: Some(SpefPartner::Node {
            net: "ghost".to_owned(),
            bit: None,
            n: 1,
        }),
        ff: 0.5,
    });
    let mut out = Vec::new();
    let d = write_spef(&header(true), &[net], &mut out).unwrap_err();
    assert_eq!(out.len(), 0);
    assert_eq!(d.code().as_str(), "SPF0008");
    assert!(d.message.contains("\"ghost\""), "{}", d.message);
}

#[test]
fn a_failing_sink_is_spf0007() {
    struct Fail;
    impl std::io::Write for Fail {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let d = write_spef(&header(false), &[two_pin_net()], &mut Fail).unwrap_err();
    assert_eq!(d.code().as_str(), "SPF0007");
    assert_eq!(d.message, "cannot write the SPEF output: disk full");
}

#[test]
fn the_model_holds_header_and_nets() {
    let s = Spef {
        header: header(false),
        nets: vec![two_pin_net()],
        bus_delimiter: Some(('[', ']')),
    };
    assert_eq!(
        write_spef_string(&s.header, &s.nets).unwrap(),
        write_spef_string(&header(false), &[two_pin_net()]).unwrap()
    );
}

#[test]
fn a_backslash_in_a_name_is_written_as_two() {
    let mut n = two_pin_net();
    n.name = "a\\b[".to_owned();
    n.caps = vec![ground(SpefNode::Internal(1), 1.0)];
    n.res = vec![];
    let text = write_spef_string(&header(false), &[n]).unwrap();
    assert!(text.contains("\n*D_NET a\\\\b\\[ 1\n"), "{text}");
}

#[test]
fn a_pin_in_a_capacitor_with_the_text_of_a_net_node_is_spf0005() {
    // `n2:4` in a capacitor of `n1` would read as a node of the net `n2`.
    let mut n = two_pin_net();
    n.caps.push(SpefCap {
        a: pin("u0", "A"),
        b: Some(SpefPartner::Pin {
            inst: "n2".to_owned(),
            pin: "4".to_owned(),
        }),
        ff: 1.0,
    });
    let nets = [n, other_net()];
    let d = write_spef_string(&header(false), &nets).unwrap_err();
    assert_eq!(d.code().as_str(), "SPF0005");
    // With the name map the instance has an id of its own.
    write_spef_string(&header(true), &nets).unwrap();
}

/// A bit of a bus whose name has brackets: the brackets of the name are escaped, the bit is
/// not, in the `*D_NET` line, in an internal node and in the name map. A scalar with brackets
/// in its name escapes all of them.
#[test]
fn a_bus_bit_escapes_the_brackets_of_its_bus_name_only() {
    let net = |name: &str, bit| SpefNet {
        name: name.to_owned(),
        bit,
        escaped: false,
        conns: vec![],
        caps: vec![ground(SpefNode::Internal(1), 1.0)],
        res: vec![],
    };
    let header = |map| SpefHeader {
        ports: vec![],
        ..header(map)
    };
    let text = write_spef_string(&header(false), &[net("g[2].q", Some(1))]).unwrap();
    assert_eq!(
        text,
        format!("{HEAD}\n*D_NET g\\[2\\]\\.q[1] 1\n*CONN\n*CAP\n1 g\\[2\\]\\.q[1]:1 1\n*END\n")
    );
    let text = write_spef_string(&header(true), &[net("g[2].q", Some(1))]).unwrap();
    assert!(text.contains("\n*1 g\\[2\\]\\.q[1]\n"), "{text}");
    let text = write_spef_string(&header(false), &[net("g[2]", None)]).unwrap();
    assert!(text.contains("\n*D_NET g\\[2\\] 1\n"), "{text}");
    // The bit and the scalar of the same text are two names.
    let two = [net("a", Some(0)), net("a[0]", None)];
    assert!(write_spef_string(&header(false), &two).is_ok());
}

/// Numbers are the exact shortest text of the value, zero is written without a sign, and the
/// limits of the range are written while a value beyond them is `SPF0006`.
#[test]
fn numbers_are_exact_ranges_hold_and_zero_is_normalised() {
    let cap_of = |v: f64| {
        let mut n = two_pin_net();
        n.caps = vec![ground(SpefNode::Internal(1), v)];
        write_spef_string(&header(false), &[n])
    };
    let text = cap_of(0.1 + 0.2).unwrap();
    assert!(text.contains("\n1 n1:1 0.30000000000000004\n"), "{text}");
    assert!(text.contains("\n*D_NET n1 0.30000000000000004\n"), "{text}");
    assert!(cap_of(1e-12).unwrap().contains("\n1 n1:1 0.000000000001\n"));
    assert!(cap_of(1e12).unwrap().contains("\n1 n1:1 1000000000000\n"));
    assert!(cap_of(-0.0).unwrap().contains("\n1 n1:1 0\n"));
    assert!(cap_of(0.0).unwrap().contains("\n1 n1:1 0\n"));
    for v in [0.1 + 0.2, 123_456.789_012_345_6, 1e12] {
        let text = cap_of(v).unwrap();
        let w = text
            .lines()
            .find_map(|l| l.strip_prefix("1 n1:1 "))
            .unwrap();
        assert_eq!(w.parse::<f64>().unwrap(), v);
    }
    // A resistance and a coordinate have the same range; a negative coordinate is fine.
    for (v, edit) in [(1e-13, 1_u8), (-0.5, 1), (2e12, 2), (1e13, 2)] {
        let mut n = two_pin_net();
        match edit {
            1 => n.res[0].2 = v,
            _ => {
                n.conns[0] = SpefConn::Port {
                    name: "a".to_owned(),
                    dir: SpefDir::Input,
                    xy: Some((v, 0.0)),
                };
            }
        }
        let d = write_spef_string(&header(false), &[n]).unwrap_err();
        assert_eq!(d.code().as_str(), "SPF0006", "{v}");
        assert!(
            d.message
                .contains(" is outside the range the writer writes: "),
            "{}",
            d.message
        );
    }
    let mut n = two_pin_net();
    n.conns[0] = SpefConn::Port {
        name: "a".to_owned(),
        dir: SpefDir::Input,
        xy: Some((-2.5, 0.0)),
    };
    let text = write_spef_string(&header(false), &[n]).unwrap();
    assert!(text.contains("*P a I *C -2.5 0\n"), "{text}");
}

#[test]
fn output_is_deterministic() {
    let mut other = two_pin_net();
    other.name = "n0".to_owned();
    other.conns.push(SpefConn::Pin {
        inst: "u1".to_owned(),
        pin: "X".to_owned(),
        dir: SpefDir::Output,
        xy: None,
        cell: Some("c".to_owned()),
    });
    let nets = [two_pin_net(), other];
    for map in [false, true] {
        let a = write_spef_string(&header(map), &nets).unwrap();
        let b = write_spef_string(&header(map), &nets).unwrap();
        let mut c = Vec::new();
        write_spef(&header(map), &nets, &mut c).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.as_bytes(), &c[..]);
    }
    // Instance ids follow the name order, not the order of first use.
    let text = write_spef_string(&header(true), &nets).unwrap();
    assert!(
        text.contains("\n*NAME_MAP\n*1 n1\n*2 n0\n*3 u0\n*4 u1\n"),
        "{text}"
    );
}

/// The `*` keywords of a text: the words that start with `*` and a capital letter.
fn keywords(text: &str) -> std::collections::BTreeSet<String> {
    text.split_whitespace()
        .filter(|w| {
            let mut c = w.chars();
            c.next() == Some('*') && c.next().is_some_and(|x| x.is_ascii_uppercase())
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn written_list_matches_output() {
    use std::collections::BTreeSet;
    let mut net = two_pin_net();
    net.conns[0] = SpefConn::Port {
        name: "a".to_owned(),
        dir: SpefDir::Input,
        xy: Some((1.0, 2.0)),
    };
    net.caps.push(SpefCap {
        a: SpefNode::Internal(1),
        b: Some(SpefPartner::Pin {
            inst: "u0".to_owned(),
            pin: "A".to_owned(),
        }),
        ff: 0.5,
    });
    let text = write_spef_string(&header(true), &[net]).unwrap();
    let want: BTreeSet<String> = sc_spef::WRITTEN
        .iter()
        .map(|(_, k)| (*k).to_owned())
        .collect();
    assert_eq!(keywords(&text), want, "{text}");
    assert_eq!(
        sc_spef::WRITTEN.len(),
        want.len(),
        "a keyword is listed twice"
    );
    let plain = write_spef_string(&header(false), &[two_pin_net()]).unwrap();
    assert!(keywords(&plain).is_subset(&want));
}

fn failure(h: &SpefHeader, nets: &[SpefNet]) -> (String, String) {
    let mut out = Vec::new();
    let Err(d) = write_spef(h, nets, &mut out) else {
        panic!("the write succeeded");
    };
    assert_eq!(out.len(), 0, "nothing is written");
    (d.code().as_str().to_owned(), d.message)
}

/// A name that is empty, has a control character or a character outside ASCII is `SPF0001`, in
/// every place a name is written and with and without the name map.
#[test]
fn unwritable_names_are_spf0001() {
    let empty = "is empty";
    let bad = "has a control character or a character outside ASCII";
    let mut cases = Vec::new();
    for (name, why) in [
        ("", empty),
        ("a\nb", bad),
        ("a\tb", bad),
        ("a\u{7f}", bad),
        ("caf\u{e9}", bad),
        ("\u{3b1}", bad),
    ] {
        let mut n = two_pin_net();
        n.name = name.to_owned();
        cases.push((n, "net", name, why));
        let mut n = two_pin_net();
        n.conns[1] = SpefConn::Pin {
            inst: name.to_owned(),
            pin: "A".to_owned(),
            dir: SpefDir::Input,
            xy: None,
            cell: Some("c".to_owned()),
        };
        n.caps.truncate(1);
        cases.push((n, "instance", name, why));
        let mut n = two_pin_net();
        n.conns[1] = SpefConn::Pin {
            inst: "u0".to_owned(),
            pin: name.to_owned(),
            dir: SpefDir::Input,
            xy: None,
            cell: Some("c".to_owned()),
        };
        n.caps.truncate(1);
        cases.push((n, "pin", name, why));
        let mut n = two_pin_net();
        n.conns[0] = SpefConn::Port {
            name: name.to_owned(),
            dir: SpefDir::Input,
            xy: None,
        };
        n.res.clear();
        cases.push((n, "port", name, why));
        let mut n = two_pin_net();
        n.conns[1] = SpefConn::Pin {
            inst: "u0".to_owned(),
            pin: "A".to_owned(),
            dir: SpefDir::Input,
            xy: None,
            cell: Some(name.to_owned()),
        };
        cases.push((n, "cell", name, why));
    }
    for (net, what, name, why) in cases {
        for map in [false, true] {
            let (code, msg) = failure(&header(map), std::slice::from_ref(&net));
            assert_eq!(code, "SPF0001", "{what} {name:?}");
            assert_eq!(
                msg,
                format!("the {what} name {name:?} {why} and cannot be written"),
                "{what} {name:?} map {map}"
            );
        }
    }
    // The design name also cannot have a quote or a backslash, which sits in the header text.
    for design in ["", "a\"b", "a\\b", "a\nb", "caf\u{e9}"] {
        let (code, msg) = failure(
            &SpefHeader {
                design: design.to_owned(),
                ..header(false)
            },
            &[],
        );
        assert_eq!(code, "SPF0001", "{design:?}");
        assert_eq!(
            msg,
            format!(
                "the design name {design:?} is empty or has a quote, a backslash, a control \
                 character or a character outside ASCII and cannot be written"
            )
        );
    }
}

/// A backslash in a net or instance name is written as two, so it reads back as the same name.
#[test]
fn a_backslash_in_a_name_is_escaped_not_refused() {
    for name in ["x\\", "a\\b", "a\\\\.b"] {
        let mut n = two_pin_net();
        n.name = name.to_owned();
        let text = write_spef_string(&header(false), &[n]).unwrap();
        let escaped: String = name
            .chars()
            .flat_map(|c| {
                if c == '\\' || c == '.' {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect();
        assert!(
            text.contains(&format!("\n*D_NET {escaped} 3.5\n")),
            "{name:?}: {text}"
        );
    }
}

/// A value that is not finite is `SPF0002`, for a capacitance (also in the total), a resistance
/// and each coordinate, with the value in the message.
#[test]
fn nonfinite_is_spf0002() {
    for (what, edit) in [
        ("total capacitance", 0u8),
        ("total capacitance", 1),
        ("resistance", 2),
        ("x coordinate", 3),
        ("y coordinate", 4),
    ] {
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut n = two_pin_net();
            match edit {
                0 => n.caps[1].ff = v,
                1 => n.caps[0].ff = v,
                2 => n.res[0].2 = v,
                3 => {
                    n.conns[0] = SpefConn::Port {
                        name: "a".to_owned(),
                        dir: SpefDir::Input,
                        xy: Some((v, 0.0)),
                    }
                }
                _ => {
                    n.conns[0] = SpefConn::Port {
                        name: "a".to_owned(),
                        dir: SpefDir::Input,
                        xy: Some((0.0, v)),
                    }
                }
            }
            let (code, msg) = failure(&header(false), &[n]);
            assert_eq!(code, "SPF0002", "{what} {v}");
            assert_eq!(
                msg,
                format!("net \"n1\": the {what} {v} is not a finite number"),
                "{what} {v}"
            );
        }
    }
    // A coupling capacitor is one of the capacitors that count.
    let mut n = two_pin_net();
    n.caps.push(SpefCap {
        a: SpefNode::Internal(1),
        b: Some(SpefPartner::Pin {
            inst: "u9".to_owned(),
            pin: "Y".to_owned(),
        }),
        ff: f64::NAN,
    });
    let (code, msg) = failure(&header(false), &[n]);
    assert_eq!(
        (code.as_str(), msg.as_str()),
        (
            "SPF0002",
            "net \"n1\": the total capacitance NaN is not a finite number"
        )
    );
}

/// Net by net, in any order, the text is that of all nets at once, with the same errors.
#[test]
fn net_by_net_is_the_same_text() {
    let mut other = two_pin_net();
    other.name = "n2".to_owned();
    other.caps.push(SpefCap {
        a: SpefNode::Internal(1),
        b: Some(SpefPartner::Node {
            net: "n1".to_owned(),
            bit: None,
            n: 1,
        }),
        ff: 0.25,
    });
    let nets = [two_pin_net(), other];
    let header = SpefHeader {
        ports: vec![("a".to_owned(), SpefDir::Input)],
        ..header(false)
    };
    let names = || nets.iter().map(|n| (n.name.as_str(), n.bit));
    let (writer, mut text) = NetWriter::new(&header.design, &header.ports, names()).unwrap();
    let last = writer.text(&nets[1]).unwrap();
    text += &writer.text(&nets[0]).unwrap();
    text += &last;
    assert_eq!(text, write_spef_string(&header, &nets).unwrap());

    // A net in parts.
    let caps = &nets[1].caps;
    let bare = SpefNet {
        caps: Vec::new(),
        ..nets[1].clone()
    };
    let sum = caps.iter().map(|c| c.ff).sum();
    let mut parts = writer.begin(&bare, (caps.len(), sum)).unwrap();
    for (i, c) in caps.iter().enumerate() {
        parts += &writer.caps(&bare, i, std::slice::from_ref(c)).unwrap();
    }
    parts += &writer.end(&bare).unwrap();
    assert_eq!(parts, last);
    let mut nan = caps[0].clone();
    nan.ff = f64::NAN;
    let d = writer.caps(&bare, 0, &[nan]).unwrap_err();
    assert!(d.message.starts_with("net \"n2\": "), "{}", d.message);

    // A partner in a net that is not written, a value, a name twice, a design without a name.
    let (one, _) = NetWriter::new("top", &[], [("n2", None)].into_iter()).unwrap();
    assert_eq!(one.text(&nets[1]).unwrap_err().code().as_str(), "SPF0008");
    let mut bad = two_pin_net();
    bad.res[0].2 = f64::INFINITY;
    let d = writer.text(&bad).unwrap_err();
    assert_eq!(d.code().as_str(), "SPF0002");
    assert!(d.message.starts_with("net \"n1\": "), "{}", d.message);
    let code = |design: &str, names: &[&str]| {
        let names = names.iter().map(|n| (*n, None));
        let made = NetWriter::new(design, &[], names);
        made.err().map(|d| d.code().as_str().to_owned())
    };
    assert_eq!(code("top", &["n1", "n1"]).as_deref(), Some("SPF0003"));
    assert_eq!(code("", &["n1"]).as_deref(), Some("SPF0001"));
    assert_eq!(code("top", &["n1", "n2"]), None);
}
