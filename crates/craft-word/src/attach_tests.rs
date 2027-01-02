//! Tests of the wires: the builder, the text form, the checkpoint, the verifier rules and the
//! flattening of a pass-through.

use std::fmt::Write as _;
use std::sync::Arc;

use craft_db::checkpoint::read_owned;
use craft_db::{Design, DpRegionTable};

use crate::tests::{db_with, registry, write_db};
use crate::text::{Detached, parse_with, structurally_equal};
use crate::{
    Member, MemberOf, OpId, OpKind, OpSpec, ValueId, VerifyOptions, WModuleId, WORD, WordIr, print,
    verify,
};

const PAD: &str = "PAD";
const DRV: &str = "DRV";

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

/// The cells: `PAD` has an input `oe` and an inout `pad` of 4 bits, `DRV` has an input `en` and
/// an output `o` of 4 bits.
fn cells(ir: &mut WordIr) -> (WModuleId, WModuleId) {
    let pad = ir.add_library_module(PAD).unwrap();
    let oe = input(ir, pad, "oe", 1);
    ir.add_op(
        pad,
        OpSpec::LibraryOutput {
            name: "q",
            width: 1,
            deps: &[oe],
        },
        None,
        None,
    )
    .unwrap();
    ir.add_inout(pad, "pad", 4).unwrap();
    let drv = ir.add_library_module(DRV).unwrap();
    let en = input(ir, drv, "en", 1);
    ir.add_op(
        drv,
        OpSpec::LibraryOutput {
            name: "o",
            width: 4,
            deps: &[en],
        },
        None,
        None,
    )
    .unwrap();
    (pad, drv)
}

struct Model {
    ir: WordIr,
    top: WModuleId,
    pad_inst: OpId,
    drv_inst: OpId,
}

/// `top` has the inout `io`, a pad cell and a driver cell, and one wire that joins the three.
fn model() -> Model {
    let mut ir = WordIr::new();
    let (pad, drv) = cells(&mut ir);
    let top = ir.add_module("top").unwrap();
    let oe = input(&mut ir, top, "oe", 1);
    ir.add_inout(top, "io", 4).unwrap();
    let pad_inst = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: pad,
                name: "u_pad",
                args: &[oe],
            },
            None,
            None,
        )
        .unwrap();
    let drv_inst = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: drv,
                name: "u_drv",
                args: &[oe],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        top,
        "io",
        &[
            Member {
                of: MemberOf::Port { port: 0 },
                lo: 0,
                hi: 4,
            },
            Member {
                of: MemberOf::Pin {
                    inst: pad_inst,
                    pin: 0,
                },
                lo: 0,
                hi: 4,
            },
            Member {
                of: MemberOf::Drive {
                    inst: drv_inst,
                    result: 0,
                },
                lo: 0,
                hi: 4,
            },
        ],
    )
    .unwrap();
    Model {
        ir,
        top,
        pad_inst,
        drv_inst,
    }
}

fn messages(ir: &WordIr) -> Vec<(String, String)> {
    verify(ir, &DpRegionTable::default(), &VerifyOptions::structural(0))
        .diags
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn mem(of: MemberOf, lo: u32, hi: u32) -> Member {
    Member { of, lo, hi }
}

#[test]
fn the_model_verifies_and_a_driver_with_a_pad_pin_is_one_driver() {
    let m = model();
    assert_eq!(messages(&m.ir), Vec::<(String, String)>::new());
    let entries = m.ir.attach_entries(m.top);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "io");
    assert_eq!(entries[0].members.len(), 3);
    assert_eq!(m.ir.inout_ports(m.top)[0].name, "io");
}

#[test]
fn the_text_form_writes_inout_and_attach_and_reads_them_back_exactly() {
    let m = model();
    let text = print(&m.ir, &Design::new());
    let want = "sc.word 1\n\
library \"PAD\" {\n  %0 = input \"oe\" : i1\n  %1 = output \"q\" %0 : i1\n  inout \"pad\" : i4\n}\n\
library \"DRV\" {\n  %0 = input \"en\" : i1\n  %1 = output \"o\" %0 : i4\n}\n\
module \"top\" {\n  %0 = input \"oe\" : i1\n  %1 = inst \"PAD\" \"u_pad\" (%0) : i1\n  %2 = inst \"DRV\" \"u_drv\" (%0) : i4\n  \
inout \"io\" : i4\n  attach \"io\" port \"io\" 0..4, pin \"u_pad\" \"pad\" 0..4, drive \"u_drv\" \"o\" 0..4\n}\n";
    assert_eq!(text, want);
    let (back, notes) = parse_with(&text, "t", &mut Detached::default()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert!(structurally_equal(&m.ir, &back));
    assert_eq!(print(&back, &Design::new()), text);
}

#[test]
fn a_callee_that_comes_later_in_the_text_is_resolved() {
    let m = model();
    let text = print(&m.ir, &Design::new());
    // The cells after the module that uses them.
    let (cells, top) = text.split_at(text.find("module \"top\"").unwrap());
    let header_end = cells.find('\n').unwrap() + 1;
    let swapped = format!("{}{top}{}", &cells[..header_end], &cells[header_end..]);
    let (back, _) = parse_with(&swapped, "t", &mut Detached::default()).unwrap();
    // The modules keep the order of the text, and the wires name the callee pins all the same.
    assert_eq!(print(&back, &Design::new()), swapped);
}

#[test]
fn the_text_reader_names_what_it_cannot_find() {
    let m = model();
    let text = print(&m.ir, &Design::new());
    for (from, to, code, needle) in [
        (
            "port \"io\" 0..4",
            "port \"nope\" 0..4",
            "WRD0202",
            "has no inout port \"nope\"",
        ),
        (
            "pin \"u_pad\" \"pad\"",
            "pin \"u_pad\" \"nope\"",
            "WRD0202",
            "has no inout port \"nope\"",
        ),
        (
            "pin \"u_pad\" \"pad\"",
            "pin \"x\" \"pad\"",
            "WRD0202",
            "has no instance \"x\"",
        ),
        (
            "drive \"u_drv\" \"o\"",
            "drive \"u_drv\" \"x\"",
            "WRD0202",
            "has no output \"x\"",
        ),
        (
            "attach \"io\" port",
            "attach \"io\" wire",
            "WRD0201",
            "expected `port`, `pin`, `drive` or `load`",
        ),
    ] {
        let bad = text.replace(from, to);
        let e = parse_with(&bad, "t", &mut Detached::default()).unwrap_err();
        assert_eq!(e[0].code().as_str(), code, "{from}: {e:?}");
        assert!(e[0].message.contains(needle), "{from}: {}", e[0].message);
    }
}

#[test]
fn the_checkpoint_round_trips_the_wires_byte_for_byte() {
    let m = model();
    let golden = m.ir.golden();
    let db = db_with(vec![Arc::new(m.ir.clone()), Arc::new(golden)], 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert!(got.content_eq(&m.ir));
    assert_eq!(got.attach_entries(m.top), m.ir.attach_entries(m.top));
    assert_eq!(got.inout_ports(m.top), m.ir.inout_ports(m.top));
    let w2 = write_db(&loaded, &dir.path().join("b"));
    assert_eq!(
        std::fs::read(dir.path().join("a")).unwrap(),
        std::fs::read(dir.path().join("b")).unwrap()
    );
    assert_eq!(w.manifest_hash, w2.manifest_hash);
    // Wires that differ are not content equal.
    let mut other = m.ir.clone();
    other
        .add_attach(m.top, "again", &[mem(MemberOf::Port { port: 0 }, 0, 1)])
        .unwrap();
    assert!(!other.content_eq(&m.ir));
}

#[test]
fn the_checkpoint_loader_refuses_a_wire_that_points_out_of_range() {
    let m = model();
    let mut bad = m.ir.clone();
    // A member that names an inout port that the module does not have.
    bad.wires.member_a.set(0, [0, 99]);
    let db = db_with(vec![Arc::new(bad)], 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let e = craft_api::diag::Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err());
    assert_eq!(e.code().as_str(), "DB0106");
    assert!(
        e.message.contains("word.attach.members.a") && e.message.contains("out of range"),
        "{}",
        e.message
    );
}

#[test]
fn a_wire_that_logic_reads_is_wrd0123() {
    let mut m = model();
    // An output of the module reads the driver pin that is on the wire.
    let r = val(&m.ir, m.drv_inst);
    m.ir.add_op(
        m.top,
        OpSpec::Output {
            name: "y",
            value: r,
        },
        None,
        None,
    )
    .unwrap();
    let got = messages(&m.ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0123");
    assert_eq!(
        got[0].1,
        format!(
            "u_drv.o is on the wire \"io\" of module \"top\" and wop#{} reads it: a bit is in the graph or on a wire, not both",
            m.ir.op_count() - 1
        )
    );
}

#[test]
fn an_extract_that_reads_other_bits_is_not_a_read_of_the_wire() {
    // The wire covers bits 0..2 of the 4-bit driver output; an extract of bits 2..4 is logic that
    // reads other bits.
    let mut ir = WordIr::new();
    let (pad, drv) = cells(&mut ir);
    let _ = pad;
    let top = ir.add_module("top").unwrap();
    let en = input(&mut ir, top, "en", 1);
    ir.add_inout(top, "io", 2).unwrap();
    let d = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: drv,
                name: "u_drv",
                args: &[en],
            },
            None,
            None,
        )
        .unwrap();
    let o = val(&ir, d);
    ir.add_attach(
        top,
        "io",
        &[
            mem(MemberOf::Port { port: 0 }, 0, 2),
            mem(MemberOf::Drive { inst: d, result: 0 }, 0, 2),
        ],
    )
    .unwrap();
    let hi = ir
        .add_op(
            top,
            OpSpec::Extract {
                a: o,
                low: 2,
                width: 2,
            },
            None,
            None,
        )
        .unwrap();
    let hv = val(&ir, hi);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "hi",
            value: hv,
        },
        None,
        None,
    )
    .unwrap();
    assert_eq!(messages(&ir), Vec::<(String, String)>::new());
    let lo = ir
        .add_op(
            top,
            OpSpec::Extract {
                a: o,
                low: 1,
                width: 2,
            },
            None,
            None,
        )
        .unwrap();
    let lv = val(&ir, lo);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "lo",
            value: lv,
        },
        None,
        None,
    )
    .unwrap();
    let got = messages(&ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0123");
}

#[test]
fn a_wire_with_two_drivers_is_wrd0124() {
    let mut m = model();
    let (_, drv) = {
        let mut found = None;
        for x in m.ir.modules() {
            if m.ir.module_name(x) == DRV {
                found = Some(x);
            }
        }
        (0, found.unwrap())
    };
    let oe = ValueId::new(m.ir.op_results(m.ir.ops_of(m.top)[0]).start);
    let second =
        m.ir.add_op(
            m.top,
            OpSpec::Inst {
                callee: drv,
                name: "u_drv2",
                args: &[oe],
            },
            None,
            None,
        )
        .unwrap();
    m.ir.add_attach(
        m.top,
        "other",
        &[
            mem(
                MemberOf::Drive {
                    inst: m.drv_inst,
                    result: 0,
                },
                0,
                4,
            ),
            mem(
                MemberOf::Drive {
                    inst: second,
                    result: 0,
                },
                0,
                4,
            ),
        ],
    )
    .unwrap();
    let got = messages(&m.ir);
    let codes: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
    // The first driver is also on "io": a bit on two wires, and the new wire has two drivers.
    assert!(codes.contains(&"WRD0124"), "{got:?}");
    let two = got.iter().find(|g| g.0 == "WRD0124").unwrap();
    assert_eq!(
        two.1,
        "the wire \"other\" of module \"top\" has 2 driver pins: u_drv.o, u_drv2.o"
    );
    assert!(codes.contains(&"WRD0127"), "{got:?}");
}

#[test]
fn members_of_different_widths_are_wrd0125() {
    let mut m = model();
    m.ir.add_inout(m.top, "narrow", 2).unwrap();
    m.ir.add_attach(
        m.top,
        "bad",
        &[
            mem(MemberOf::Port { port: 1 }, 0, 2),
            mem(
                MemberOf::Pin {
                    inst: m.pad_inst,
                    pin: 0,
                },
                0,
                4,
            ),
        ],
    )
    .unwrap();
    let got = messages(&m.ir);
    let w: Vec<_> = got.iter().filter(|g| g.0 == "WRD0125").collect();
    assert_eq!(w.len(), 1, "{got:?}");
    assert_eq!(
        w[0].1,
        "the members of the wire \"bad\" of module \"top\" have different widths: narrow has 2, u_pad.pad has 4"
    );
}

#[test]
fn an_inout_bit_on_no_wire_is_wrd0126() {
    let mut m = model();
    m.ir.add_inout(m.top, "stray", 3).unwrap();
    // A wire that covers only the low two bits of it.
    m.ir.add_attach(m.top, "stray", &[mem(MemberOf::Port { port: 1 }, 0, 2)])
        .unwrap();
    let got = messages(&m.ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0126");
    assert_eq!(
        got[0].1,
        "bit 2 of the inout port \"stray\" of module \"top\" is on no wire"
    );
    // A port with no entry at all names bit 0.
    let mut none = model();
    none.ir.add_inout(none.top, "lonely", 1).unwrap();
    let got = messages(&none.ir);
    assert_eq!(
        got[0].1,
        "bit 0 of the inout port \"lonely\" of module \"top\" is on no wire"
    );
}

#[test]
fn a_bit_on_two_wires_is_wrd0127() {
    let mut m = model();
    m.ir.add_attach(m.top, "again", &[mem(MemberOf::Port { port: 0 }, 3, 4)])
        .unwrap();
    let got = messages(&m.ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0127");
    assert_eq!(
        got[0].1,
        "bit 3 of io is on the wires \"io\" and \"again\" of module \"top\""
    );
}

#[test]
fn two_instances_with_the_name_of_a_member_are_wrd0128() {
    let mut m = model();
    let (pad, _) = {
        let mut found = None;
        for x in m.ir.modules() {
            if m.ir.module_name(x) == PAD {
                found = Some(x);
            }
        }
        (found.unwrap(), 0)
    };
    let oe = ValueId::new(m.ir.op_results(m.ir.ops_of(m.top)[0]).start);
    m.ir.add_op(
        m.top,
        OpSpec::Inst {
            callee: pad,
            name: "u_pad",
            args: &[oe],
        },
        None,
        None,
    )
    .unwrap();
    let got = messages(&m.ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0128");
    assert_eq!(
        got[0].1,
        "the instance \"u_pad\" on the wire \"io\" of module \"top\" shares its name with another instance"
    );
}

#[test]
fn the_builder_checks_references_ranges_and_names() {
    let mut m = model();
    let code =
        |r: Result<u32, craft_api::diag::Diagnostic>| r.unwrap_err().code().as_str().to_owned();
    assert_eq!(code(m.ir.add_attach(m.top, "x", &[])), "WRD0102");
    assert_eq!(
        code(m.ir.add_attach(m.top, "x", &[mem(MemberOf::Port { port: 7 }, 0, 1)])),
        "WRD0103"
    );
    assert_eq!(
        code(m.ir.add_attach(m.top, "x", &[mem(MemberOf::Port { port: 0 }, 2, 9)])),
        "WRD0101"
    );
    assert_eq!(code(m.ir.add_inout(m.top, "io", 4)), "WRD0105");
    assert_eq!(code(m.ir.add_inout(m.top, "oe", 4)), "WRD0105");
    assert_eq!(code(m.ir.add_inout(m.top, "z", 0)), "WRD0101");
    let lib =
        m.ir.modules()
            .into_iter()
            .find(|x| m.ir.is_library(*x))
            .unwrap();
    assert_eq!(
        code(m.ir.add_attach(lib, "x", &[mem(MemberOf::Port { port: 0 }, 0, 1)])),
        "WRD0118"
    );
    let mut g = m.ir.golden();
    assert_eq!(code(g.add_inout(m.top, "q", 1)), "WRD0003");
}

/// A two-level pass-through: `top` has the inout `pad`, which joins the inout `p` of an instance
/// of `mid`; `mid` joins its inout `p` to the pin of a pad cell and to a driver. Flattening
/// merges the wires through `mid`.
fn two_levels() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let (pad, drv) = cells(&mut ir);
    let mid = ir.add_module("mid").unwrap();
    let en = input(&mut ir, mid, "en", 1);
    ir.add_inout(mid, "p", 4).unwrap();
    let cell = ir
        .add_op(
            mid,
            OpSpec::Inst {
                callee: pad,
                name: "c",
                args: &[en],
            },
            None,
            None,
        )
        .unwrap();
    let d = ir
        .add_op(
            mid,
            OpSpec::Inst {
                callee: drv,
                name: "d",
                args: &[en],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        mid,
        "p",
        &[
            mem(MemberOf::Port { port: 0 }, 0, 4),
            mem(MemberOf::Pin { inst: cell, pin: 0 }, 0, 4),
            mem(MemberOf::Drive { inst: d, result: 0 }, 0, 4),
        ],
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let en = input(&mut ir, top, "en", 1);
    ir.add_inout(top, "pad", 4).unwrap();
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: mid,
                name: "u",
                args: &[en],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        top,
        "pad",
        &[
            mem(MemberOf::Port { port: 0 }, 0, 4),
            mem(MemberOf::Pin { inst: u, pin: 0 }, 0, 4),
        ],
    )
    .unwrap();
    (ir, top)
}

#[test]
fn flattening_merges_the_wires_through_the_inout_ports_of_a_child() {
    let (ir, top) = two_levels();
    assert_eq!(messages(&ir), Vec::<(String, String)>::new());
    let flat = ir.flat_wires(top);
    // Four bits, each joins the pad port of the top, the pad cell and the driver of `mid`.
    assert_eq!(flat.len(), 4);
    for (bit, group) in flat.iter().enumerate() {
        assert_eq!(
            group,
            &vec![
                format!("pad[{bit}]"),
                format!("u.c.pad[{bit}]"),
                format!("u.d.o[{bit}]"),
            ],
            "bit {bit}"
        );
    }
}

#[test]
fn flattening_follows_extracts_bit_by_bit() {
    // `top.lo` (2 bits) is bits 0..2 and `top.hi` (2 bits) is bits 2..4 of the inout `p`.
    let mut ir = WordIr::new();
    let (pad, _) = cells(&mut ir);
    let top = ir.add_module("top").unwrap();
    let oe = input(&mut ir, top, "oe", 1);
    ir.add_inout(top, "lo", 2).unwrap();
    ir.add_inout(top, "hi", 2).unwrap();
    let c = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: pad,
                name: "c",
                args: &[oe],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        top,
        "lo",
        &[
            mem(MemberOf::Port { port: 0 }, 0, 2),
            mem(MemberOf::Pin { inst: c, pin: 0 }, 0, 2),
        ],
    )
    .unwrap();
    ir.add_attach(
        top,
        "hi",
        &[
            mem(MemberOf::Port { port: 1 }, 0, 2),
            mem(MemberOf::Pin { inst: c, pin: 0 }, 2, 4),
        ],
    )
    .unwrap();
    assert_eq!(messages(&ir), Vec::<(String, String)>::new());
    assert_eq!(
        ir.flat_wires(top),
        vec![
            vec!["c.pad[0]".to_owned(), "lo[0]".to_owned()],
            vec!["c.pad[1]".to_owned(), "lo[1]".to_owned()],
            vec!["c.pad[2]".to_owned(), "hi[0]".to_owned()],
            vec!["c.pad[3]".to_owned(), "hi[1]".to_owned()],
        ]
    );
}

#[test]
fn a_design_with_wires_round_trips_through_the_text_with_two_levels() {
    let (ir, _) = two_levels();
    let text = print(&ir, &Design::new());
    let (back, _) = parse_with(&text, "t", &mut Detached::default()).unwrap();
    assert!(structurally_equal(&ir, &back));
    assert_eq!(print(&back, &Design::new()), text);
}

// ----- loads -----

/// `top` has the inout `io` of 4 bits and an instance `u_adc` of the cell `ADC` (the input `ai`
/// of 4 bits and an output `q`): the operand of `ai` is a placeholder and `ai` is a load on the
/// wire of `io`. `bad_operand` gives the operand a value of the graph instead.
fn load_model(bad_operand: bool) -> (WordIr, WModuleId, OpId) {
    load_model_with(bad_operand, None)
}

/// [`load_model`] where the operand is the constant `konst` when it is given.
fn load_model_with(bad_operand: bool, konst: Option<u64>) -> (WordIr, WModuleId, OpId) {
    let mut ir = WordIr::new();
    let adc = ir.add_library_module("ADC").unwrap();
    let ai = input(&mut ir, adc, "ai", 4);
    ir.add_op(
        adc,
        OpSpec::LibraryOutput {
            name: "q",
            width: 1,
            deps: &[ai],
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 4);
    ir.add_inout(top, "io", 4).unwrap();
    let operand = if let Some(k) = konst {
        let bits = crate::Bits::from_u64(4, k).unwrap();
        let c = ir.add_op(top, OpSpec::Const(&bits), None, None).unwrap();
        val(&ir, c)
    } else if bad_operand {
        a
    } else {
        let d = ir
            .add_op(top, OpSpec::Undef { width: 4 }, None, None)
            .unwrap();
        val(&ir, d)
    };
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: adc,
                name: "u_adc",
                args: &[operand],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        top,
        "io",
        &[
            mem(MemberOf::Port { port: 0 }, 0, 4),
            mem(MemberOf::Load { inst: u, pin: 0 }, 0, 4),
        ],
    )
    .unwrap();
    (ir, top, u)
}

#[test]
fn a_load_verifies_prints_and_reads_back() {
    let (ir, top, _) = load_model(false);
    assert_eq!(messages(&ir), Vec::<(String, String)>::new());
    let text = print(&ir, &Design::new());
    assert!(
        text.contains("attach \"io\" port \"io\" 0..4, load \"u_adc\" \"ai\" 0..4\n"),
        "{text}"
    );
    let (back, notes) = parse_with(&text, "t", &mut Detached::default()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert!(structurally_equal(&ir, &back));
    assert_eq!(print(&back, &Design::new()), text);
    assert_eq!(
        back.attach_entries(top)[0].members[1].of,
        ir.attach_entries(top)[0].members[1].of
    );
    // A load that names an input the cell does not have.
    let bad = text.replace("load \"u_adc\" \"ai\"", "load \"u_adc\" \"nope\"");
    let e = parse_with(&bad, "t", &mut Detached::default()).unwrap_err();
    assert_eq!(e[0].code().as_str(), "WRD0202", "{e:?}");
    assert!(
        e[0].message.contains("has no input \"nope\""),
        "{}",
        e[0].message
    );
}

#[test]
fn the_checkpoint_round_trips_a_load_byte_for_byte() {
    let (ir, top, _) = load_model(false);
    let golden = ir.golden();
    let db = db_with(vec![Arc::new(ir.clone()), Arc::new(golden)], 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert!(got.content_eq(&ir));
    assert_eq!(got.attach_entries(top), ir.attach_entries(top));
    write_db(&loaded, &dir.path().join("b"));
    assert_eq!(
        std::fs::read(dir.path().join("a")).unwrap(),
        std::fs::read(dir.path().join("b")).unwrap()
    );
}

#[test]
fn a_load_with_an_operand_from_the_graph_is_wrd0129() {
    let (ir, _, _) = load_model(true);
    let got = messages(&ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0129");
    assert_eq!(
        got[0].1,
        "u_adc.ai is a load on the wire \"io\" of module \"top\": it must be an input of a cell, with an `undef` or the constant 0 as operand"
    );
}

#[test]
fn a_load_on_an_instance_of_a_module_with_a_body_is_wrd0129() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let x = input(&mut ir, leaf, "x", 4);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: x,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    ir.add_inout(top, "io", 4).unwrap();
    let d = ir
        .add_op(top, OpSpec::Undef { width: 4 }, None, None)
        .unwrap();
    let dv = val(&ir, d);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[dv],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        top,
        "io",
        &[
            mem(MemberOf::Port { port: 0 }, 0, 4),
            mem(MemberOf::Load { inst: u, pin: 0 }, 0, 4),
        ],
    )
    .unwrap();
    let got = messages(&ir);
    assert!(got.iter().any(|g| g.0 == "WRD0129"), "{got:?}");
}

#[test]
fn flattening_returns_a_load_as_a_leaf() {
    let (ir, top, _) = load_model(false);
    let flat = ir.flat_wires(top);
    assert_eq!(flat.len(), 4);
    for (bit, group) in flat.iter().enumerate() {
        assert_eq!(
            group,
            &vec![format!("io[{bit}]"), format!("u_adc.ai[{bit}]")]
        );
    }
}

#[test]
fn a_copy_without_the_dead_rows_does_not_drop_a_member_of_a_dead_instance() {
    let mut m = model();
    // A member of a wire on an instance that is killed: the copy cannot keep the wire.
    m.ir.kill_op(m.drv_inst).unwrap();
    assert!(m.ir.compacted().is_none());
}

/// Two drivers in two instances of a module, joined by the parent: no module has two, and the
/// flat wire has two.
const TWO_CHILD_DRIVERS: &str = "sc.word 1
library \"DRV\" {
  %0 = input \"en\" : i1
  %1 = output \"o\" %0 : i1
}
module \"child\" {
  %0 = input \"en\" : i1
  %1 = inst \"DRV\" \"d\" (%0) : i1
  output \"q\" %0
  inout \"p\" : i1
  attach \"p\" port \"p\" 0..1, drive \"d\" \"o\" 0..1
}
module \"top\" {
  %0 = input \"en\" : i1
  %1 = inst \"child\" \"a\" (%0) : i1
  %2 = inst \"child\" \"b\" (%0) : i1
  inout \"io\" : i1
  attach \"io\" port \"io\" 0..1, pin \"a\" \"p\" 0..1, pin \"b\" \"p\" 0..1
}
";

#[test]
fn two_drivers_that_a_parent_joins_are_one_wire_with_two_drivers_wrd0130() {
    // The reader verifies what it reads, so the text is refused.
    let e = parse_with(TWO_CHILD_DRIVERS, "t", &mut Detached::default()).unwrap_err();
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].code().as_str(), "WRD0130", "{e:?}");
    assert!(
        e[0].message.contains("a.d.o[0]") && e[0].message.contains("b.d.o[0]"),
        "{}",
        e[0].message
    );
}

#[test]
fn a_deep_hierarchy_is_flattened_to_the_bottom() {
    // 100 levels: the flat wire reaches the leaf pin at the bottom.
    let mut text = String::from(
        "sc.word 1\nlibrary \"PAD\" {\n  %0 = input \"oe\" : i1\n  %1 = output \"q\" %0 : i1\n  inout \"pad\" : i1\n}\n",
    );
    text.push_str("module \"m100\" {\n  %0 = input \"oe\" : i1\n  %1 = inst \"PAD\" \"u\" (%0) : i1\n  output \"q\" %0\n  inout \"p\" : i1\n  attach \"p\" port \"p\" 0..1, pin \"u\" \"pad\" 0..1\n}\n");
    for k in (0..100).rev() {
        let next = k + 1;
        write!(
            text,
            "module \"m{k}\" {{\n  %0 = input \"oe\" : i1\n  %1 = inst \"m{next}\" \"x\" (%0) : i1\n  output \"q\" %0\n  inout \"p\" : i1\n  attach \"p\" port \"p\" 0..1, pin \"x\" \"p\" 0..1\n}}\n"
        )
        .unwrap();
    }
    let (ir, _) = parse_with(&text, "t", &mut Detached::default()).unwrap();
    let top = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "m0")
        .unwrap();
    let flat = ir.flat_wires(top);
    assert_eq!(flat.len(), 1, "{flat:?}");
    assert_eq!(flat[0].len(), 2);
    assert!(
        flat[0].iter().any(|l| l.ends_with("x.u.pad[0]")),
        "{flat:?}"
    );
}

#[test]
fn the_reorder_map_names_the_rows_the_call_made() {
    let m = model();
    let mut t = m.ir.clone();
    let mut order = m.ir.ops_of(m.top);
    order.reverse();
    let (ops, values) = (m.ir.op_count(), m.ir.value_count());
    let map = t.reorder_module(m.top, &order).unwrap();
    let mut seen_op = 0;
    for op in &order {
        if matches!(m.ir.op_kind(*op), OpKind::Input | OpKind::Output) {
            assert_eq!(map.after_op(*op), *op, "a port stays");
            continue;
        }
        let new = map.after_op(*op);
        assert_eq!(new.raw(), ops + seen_op, "new ops follow the order given");
        seen_op += 1;
        assert_eq!(t.op_kind(new), m.ir.op_kind(*op));
        for (old, now) in m.ir.op_results(*op).zip(t.op_results(new)) {
            assert!(now >= values, "a moved value is new");
            assert_eq!(map.after(ValueId::new(old)).raw(), now);
            assert_eq!(map.before(ValueId::new(now)).raw(), old);
        }
    }
}

#[test]
fn reordering_a_module_keeps_the_ports_and_the_attach_list() {
    let m = model();
    let mut t = m.ir.clone();
    // The instances come in the other order, so the members that name them must follow.
    let (pad, drv) = (m.pad_inst, m.drv_inst);
    let at = |o: &[OpId], x: OpId| o.iter().position(|y| *y == x).unwrap();
    let mut keep = m.ir.ops_of(m.top);
    let (x, y) = (at(&keep, pad), at(&keep, drv));
    keep.swap(x, y);
    t.reorder_module(m.top, &keep).unwrap();
    assert_eq!(t.inout_ports(m.top), m.ir.inout_ports(m.top));
    let after = t.attach_entries(m.top);
    assert_eq!(after.len(), 1);
    let names: Vec<&str> = after[0]
        .members
        .iter()
        .filter_map(|mem| match mem.of {
            MemberOf::Pin { inst, .. } | MemberOf::Drive { inst, .. } => {
                Some(t.str(crate::StrId::new(t.op_attr(inst)[1])))
            }
            _ => None,
        })
        .collect();
    assert_eq!(names, ["u_pad", "u_drv"]);
    assert_eq!(t.ops_of(m.top).len(), m.ir.ops_of(m.top).len());
    // The instances are new rows, the ports are the rows they were.
    for o in t.ops_of(m.top) {
        let port = matches!(t.op_kind(o), crate::OpKind::Input | crate::OpKind::Output);
        assert_eq!(o.raw() >= m.ir.op_count(), !port);
    }
}

#[test]
fn an_order_that_is_not_a_permutation_is_refused() {
    let m = model();
    let mut t = m.ir.clone();
    let mut order = t.ops_of(m.top);
    order.pop();
    assert_eq!(
        t.reorder_module(m.top, &order).unwrap_err().code().as_str(),
        "WRD0103"
    );
}

#[test]
fn a_load_with_the_constant_zero_is_legal_after_refine_undef_only() {
    let (ir, _, _) = load_model_with(false, Some(0));
    // The verifier takes the constant 0 as the placeholder that `refine_undef` made.
    assert_eq!(messages(&ir), vec![]);
    // Before that pass a constant is a tie to a value.
    for stage in [
        crate::Stage::Elaborate,
        crate::Stage::MemoryMap,
        crate::Stage::Sroa,
        crate::Stage::Expand,
        crate::Stage::ExpandShiftx,
    ] {
        let got = crate::check_stage(&ir, stage);
        assert_eq!(got.len(), 1, "{stage:?}: {got:?}");
        assert_eq!(got[0].code().as_str(), "WRD0140");
        assert!(
            got[0]
                .message
                .contains("a constant operand of a load on a wire"),
            "{}",
            got[0].message
        );
    }
    assert_eq!(crate::check_stage(&ir, crate::Stage::RefineUndef), vec![]);
}

#[test]
fn a_load_with_a_constant_that_is_not_zero_is_wrd0129() {
    let (ir, _, _) = load_model_with(false, Some(1));
    let got = messages(&ir);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "WRD0129");
}
