use sc_spef::{
    Spef, SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, SpefPartner, write_spef,
    write_spef_string,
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

/// The bytes the writer of `sc-io` gives for the same inputs (ground capacitors only).
#[test]
fn writer_matches_sc_io_bytes() {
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
