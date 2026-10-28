use std::collections::BTreeSet;

use super::write::{escape, number};
use super::*;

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
                cell: "sky130_fd_sc_hd__buf_1".to_owned(),
            },
        ],
        caps: vec![(SpefNode::Internal(1), 1.25), (pin("u0", "A"), 2.25)],
        res: vec![(SpefNode::Port("a".to_owned()), SpefNode::Internal(1), 0.5)],
    }
}

const HEAD: &str = "*SPEF \"ieee 1481-1999\"\n*DESIGN \"top\"\n\
    *DATE \"1970-01-01 00:00:00\"\n*VENDOR \"SiliconCraft\"\n*PROGRAM \"SiliconCraft\"\n\
    *VERSION \"1.0\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\" \"PIN_CAP NONE\"\n*DIVIDER /\n\
    *DELIMITER :\n*BUS_DELIMITER []\n*T_UNIT 1 PS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n\
    *L_UNIT 1 HENRY\n";

#[test]
fn two_pin_net_golden() {
    let text = write_spef_string(&header(false), &[two_pin_net()]).unwrap();
    let want = format!(
        "{HEAD}\n*PORTS\na I\ny O\n\n*D_NET n1 3.5\n*CONN\n*P a I\n\
         *I u0:A I *D sky130_fd_sc_hd__buf_1\n*CAP\n1 n1:1 1.25\n2 u0:A 2.25\n\
         *RES\n1 a n1:1 0.5\n*END\n"
    );
    assert_eq!(text, want);
}

#[test]
fn name_map_golden() {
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
fn pin_coordinates_and_both_direction() {
    let net = SpefNet {
        name: "n".to_owned(),
        bit: None,
        conns: vec![SpefConn::Pin {
            inst: "u".to_owned(),
            pin: "IO".to_owned(),
            dir: SpefDir::Both,
            xy: Some((0.1, 2.0)),
            cell: "c".to_owned(),
        }],
        caps: vec![],
        res: vec![],
    };
    let h = SpefHeader {
        ports: vec![],
        ..header(false)
    };
    let text = write_spef_string(&h, &[net]).unwrap();
    assert_eq!(
        text,
        format!("{HEAD}\n*D_NET n 0\n*CONN\n*I u:IO B *C 0.1 2 *D c\n*END\n")
    );
}

#[test]
fn escaped_names_golden() {
    let net = SpefNet {
        name: "bus".to_owned(),
        bit: Some(3),
        conns: vec![SpefConn::Pin {
            inst: "u[1]/x.y".to_owned(),
            pin: "A[0]".to_owned(),
            dir: SpefDir::Input,
            xy: None,
            cell: "c-1".to_owned(),
        }],
        caps: vec![(SpefNode::Internal(7), 1.0)],
        res: vec![],
    };
    let h = SpefHeader {
        ports: vec![("p q".to_owned(), SpefDir::Input)],
        ..header(false)
    };
    let text = write_spef_string(&h, std::slice::from_ref(&net)).unwrap();
    // Net and pin names keep their brackets, an instance name escapes them, a space and a
    // dot are escaped, `/` and `_` are not.
    let want = format!(
        "{HEAD}\n*PORTS\np\\ q I\n\n*D_NET bus[3] 1\n*CONN\n\
         *I u\\[1\\]/x\\.y:A[0] I *D c\\-1\n*CAP\n1 bus[3]:7 1\n*END\n"
    );
    assert_eq!(text, want);
    // The map escapes instance names the same way.
    let text = write_spef_string(&header(true), &[net]).unwrap();
    assert!(text.contains("\n*2 u\\[1\\]/x\\.y\n"), "{text}");
    assert!(text.contains("\n*1 bus[3]\n"), "{text}");
}

/// A bit of a bus whose name has brackets: the brackets of the name are escaped, the bit is
/// not, in the `*D_NET` line, in an internal node and in the name map. A scalar with brackets
/// in its name escapes all of them.
#[test]
fn a_bus_bit_escapes_the_brackets_of_its_bus_name_only() {
    let net = |name: &str, bit| SpefNet {
        name: name.to_owned(),
        bit,
        conns: vec![],
        caps: vec![(SpefNode::Internal(1), 1.0)],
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

#[test]
fn an_escaped_character_is_not_escaped_twice() {
    // A backslash before a special character is kept and the character is not escaped again.
    assert_eq!(escape("net", "a\\.b", false).unwrap(), "a\\.b");
    assert_eq!(escape("net", "a.b", false).unwrap(), "a\\.b");
    assert_eq!(escape("instance", "a\\[0\\]", true).unwrap(), "a\\[0\\]");
}

fn code_of(r: Result<String, sc_api::diag::Diagnostic>) -> (String, String) {
    let d = r.unwrap_err();
    (d.code().as_str().to_owned(), d.message)
}

#[test]
fn unwritable_names_are_spf0001() {
    let mut cases = Vec::new();
    for bad in ["", "a\nb", "caf\u{e9}", "x\\", "a\\b", "a\\\\.b"] {
        let mut n = two_pin_net();
        n.name = bad.to_owned();
        cases.push((n, "net"));
        let mut n = two_pin_net();
        n.conns[1] = SpefConn::Pin {
            inst: bad.to_owned(),
            pin: "A".to_owned(),
            dir: SpefDir::Input,
            xy: None,
            cell: "c".to_owned(),
        };
        n.caps.truncate(1);
        cases.push((n, "instance"));
    }
    for (net, what) in cases {
        for map in [false, true] {
            let (code, msg) = code_of(write_spef_string(&header(map), std::slice::from_ref(&net)));
            assert_eq!(code, "SPF0001");
            assert!(
                msg.starts_with(&format!("the {what} name ")) && msg.ends_with("cannot be written"),
                "{msg}"
            );
        }
    }
    let (code, msg) = code_of(write_spef_string(
        &SpefHeader {
            design: "a\"b".to_owned(),
            ..header(false)
        },
        &[],
    ));
    assert_eq!(code, "SPF0001");
    assert!(
        msg.starts_with("the design name \"a\\\"b\" is empty or has a quote"),
        "{msg}"
    );
    let (_, msg) = code_of(write_spef_string(
        &header(false),
        &[{
            let mut n = two_pin_net();
            n.name = "x\\".to_owned();
            n
        }],
    ));
    assert_eq!(
        msg,
        "the net name \"x\\\\\" ends in a backslash and cannot be written"
    );
}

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
                0 => n.caps[1].1 = v,
                1 => n.caps[0].1 = v,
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
            let (code, msg) = code_of(write_spef_string(&header(false), &[n]));
            assert_eq!(code, "SPF0002");
            assert_eq!(msg, format!("the {what} {v} is not a finite number"));
        }
    }
}

#[test]
fn nothing_is_written_on_error() {
    let mut n = two_pin_net();
    n.res[0].2 = f64::NAN;
    n.name = "n2".to_owned();
    let mut out = Vec::new();
    let d = write_spef(&header(false), &[two_pin_net(), n], &mut out).unwrap_err();
    assert_eq!(d.code().as_str(), "SPF0002");
    assert_eq!(out.len(), 0);
}

#[test]
fn a_failing_sink_is_io0002() {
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
    assert_eq!(d.code().as_str(), "IO0002");
    assert_eq!(d.message, "cannot write the SPEF output: disk full");
}

#[test]
fn numbers_are_exact_and_zero_is_normalised() {
    assert_eq!(
        number("x", 0.1 + 0.2, false).unwrap(),
        "0.30000000000000004"
    );
    assert_eq!(number("x", 1e-12, false).unwrap(), "0.000000000001");
    assert_eq!(number("x", -0.0, false).unwrap(), "0");
    assert_eq!(number("x", 0.0, false).unwrap(), "0");
    assert_eq!(number("x", -2.5, false).unwrap(), "-2.5");
    for v in [0.1 + 0.2, 1e-12, 123_456.789_012_345_6, 1e12] {
        assert_eq!(number("x", v, false).unwrap().parse::<f64>().unwrap(), v);
    }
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
        cell: "c".to_owned(),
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

/// The `*` keywords of a text: the first word of a line that starts with `*` and a letter,
/// and the `*C` and `*D` words inside connection lines.
fn keywords(text: &str) -> BTreeSet<String> {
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
    let mut net = two_pin_net();
    net.conns[0] = SpefConn::Port {
        name: "a".to_owned(),
        dir: SpefDir::Input,
        xy: Some((1.0, 2.0)),
    };
    let text = write_spef_string(&header(true), &[net]).unwrap();
    let want: BTreeSet<String> = WRITTEN.iter().map(|(_, k)| (*k).to_owned()).collect();
    assert_eq!(keywords(&text), want, "{text}");
    assert_eq!(WRITTEN.len(), want.len(), "a keyword is listed twice");
    // The unmapped form emits a subset.
    let plain = write_spef_string(&header(false), &[two_pin_net()]).unwrap();
    assert!(keywords(&plain).is_subset(&want));
}

#[test]
fn a_backslash_must_escape_something_that_needs_it() {
    // `a\b` would read back as `ab`; `a\.b` is the escape of `a.b`.
    let e = escape("net", "a\\b", false).unwrap_err();
    assert_eq!(e.code().as_str(), "SPF0001");
    assert_eq!(
        e.message,
        "the net name \"a\\\\b\" has a backslash that is not followed by a character that needs one and cannot be written"
    );
    assert!(escape("net", "a\\\\.b", false).is_err());
    assert_eq!(escape("net", "a\\.b", false).unwrap(), "a\\.b");
}

#[test]
fn duplicate_net_names_are_spf0003() {
    let mut b = two_pin_net();
    b.name = "n1".to_owned();
    let mut c = two_pin_net();
    c.name = "n2".to_owned();
    let (code, msg) = code_of(write_spef_string(&header(false), &[two_pin_net(), c, b]));
    assert_eq!(code, "SPF0003");
    assert_eq!(
        msg,
        "the net name \"n1\" is used by the nets 1 and 3 (counted from 1)"
    );
}

#[test]
fn nodes_outside_the_net_are_spf0004() {
    let mut n = two_pin_net();
    n.caps.push((pin("u9", "A"), 1.0));
    let (code, msg) = code_of(write_spef_string(&header(false), &[n]));
    assert_eq!(code, "SPF0004");
    assert!(
        msg.starts_with("the node Pin { inst: \"u9\", pin: \"A\" } of the net \"n1\" is neither"),
        "{msg}"
    );
    let mut n = two_pin_net();
    n.res
        .push((SpefNode::Internal(1), SpefNode::Port("zz".to_owned()), 1.0));
    assert_eq!(code_of(write_spef_string(&header(true), &[n])).0, "SPF0004");
}

#[test]
fn a_pin_that_looks_like_an_internal_node_is_spf0005() {
    let mut n = two_pin_net();
    n.conns.push(SpefConn::Pin {
        inst: "n1".to_owned(),
        pin: "1".to_owned(),
        dir: SpefDir::Input,
        xy: None,
        cell: "c".to_owned(),
    });
    let (code, msg) = code_of(write_spef_string(&header(false), &[n.clone()]));
    assert_eq!(code, "SPF0005");
    assert_eq!(
        msg,
        "the pin \"n1\"/\"1\" of the net \"n1\" has the text of an internal node of the net"
    );
    // The name map gives the two other texts.
    assert!(write_spef_string(&header(true), &[n]).is_ok());
}

#[test]
fn values_out_of_range_are_spf0006() {
    for (v, edit) in [(-1.0, 0u8), (1e13, 0), (1e-13, 1), (-0.5, 1), (2e12, 2)] {
        let mut n = two_pin_net();
        match edit {
            0 => n.caps[0].1 = v,
            1 => n.res[0].2 = v,
            _ => {
                n.conns[0] = SpefConn::Port {
                    name: "a".to_owned(),
                    dir: SpefDir::Input,
                    xy: Some((v, 0.0)),
                }
            }
        }
        let (code, msg) = code_of(write_spef_string(&header(false), &[n]));
        assert_eq!(code, "SPF0006", "{v}");
        assert!(
            msg.contains(" is outside the range the writer writes: "),
            "{msg}"
        );
    }
    // The limits are written, and a negative coordinate is fine.
    assert_eq!(number("x", 1e12, true).unwrap(), "1000000000000");
    assert_eq!(number("x", 1e-12, true).unwrap(), "0.000000000001");
    assert_eq!(number("x", -2.5, false).unwrap(), "-2.5");
    assert_eq!(number("x", 0.0, true).unwrap(), "0");
}

#[test]
fn the_total_is_the_sum_of_the_capacitors() {
    let text = write_spef_string(&header(false), &[two_pin_net()]).unwrap();
    assert!(text.contains("*D_NET n1 3.5\n"), "{text}");
}
