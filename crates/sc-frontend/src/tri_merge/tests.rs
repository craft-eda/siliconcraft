//! Tests of the merge as a reader without an exchange uses it: the drivers are values that the
//! test built.

use sc_db::Design;
use sc_word::{Bits, OpId, VerifyOptions, eval_comb, print, verify};

use super::*;
use crate::codes::RTL0245;

/// A module `m` with `n` drivers of `width` bits, each an enable and a data input, and the merge
/// of them as the output `y`.
fn bus(n: u32, width: u32) -> (WordIr, WModuleId, Vec<Driver>, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let mut drivers = Vec::new();
    for k in 0..n {
        let mut input = |name: String, width| {
            let name = &name;
            let op = ir.add_op(m, OpSpec::Input { name, width }, None, None);
            ValueId::new(ir.op_results(op.unwrap()).start)
        };
        let en = input(format!("en{k}"), 1);
        let data = input(format!("d{k}"), width);
        drivers.push(Driver { en, data });
    }
    let value = merge(&drivers, width, &mut |spec| {
        let op = ir.add_op(m, spec, None, None)?;
        Ok(ValueId::new(ir.op_results(op).start))
    })
    .unwrap();
    let y = OpSpec::Output { name: "y", value };
    ir.add_op(m, y, None, None).unwrap();
    let r = verify(
        &ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    (ir, m, drivers, value)
}

/// Every enable and data of two and of three drivers against the table: no driver on, or two on
/// with different data, is a free value, and else the net has the data of the enabled ones.
#[test]
fn the_value_is_that_of_the_resolution_table() {
    for n in [2u32, 3] {
        let (ir, m, drivers, value) = bus(n, 2);
        for pattern in 0..1u64 << (3 * n) {
            let driver = |k: usize| (pattern >> (3 * k) & 1 == 1, pattern >> (3 * k + 1) & 3);
            let bits = |w, v| Bits::from_u64(w, v).unwrap();
            let free: Vec<(ValueId, Bits)> = (0..drivers.len())
                .flat_map(|k| {
                    let (on, data) = driver(k);
                    [
                        (drivers[k].en, bits(1, u64::from(on))),
                        (drivers[k].data, bits(2, data)),
                    ]
                })
                .collect();
            let vals = eval_comb(&ir, m, &free).unwrap();
            let got = &vals.iter().find(|(v, _)| *v == value).unwrap().1;
            let on: BTreeSet<u64> = (0..drivers.len())
                .map(driver)
                .filter(|d| d.0)
                .map(|d| d.1)
                .collect();
            if let (1, Some(d)) = (on.len(), on.first()) {
                assert!(got.is_known(), "{n} drivers, {pattern:#b}");
                assert_eq!(got.bits, bits(2, *d), "{n} drivers, {pattern:#b}");
            } else {
                assert_eq!(got.care, Bits::zero(2), "{n} drivers, {pattern:#b}");
            }
        }
    }
}

/// The form of the merge is fixed: the goldens of every reader have these ops in this order.
#[test]
fn the_merge_has_one_form() {
    let (ir, ..) = bus(3, 4);
    let want = "sc.word 1\nmodule \"m\" {\n  \
        %0 = input \"en0\" : i1\n  %1 = input \"d0\" : i4\n  \
        %2 = input \"en1\" : i1\n  %3 = input \"d1\" : i4\n  \
        %4 = input \"en2\" : i1\n  %5 = input \"d2\" : i4\n  \
        %6 = mux %2, %3, %5 : i4\n  %7 = mux %0, %1, %6 : i4\n  \
        %8 = icmp ne %3, %7 : i1\n  %9 = and %2, %8 : i1\n  \
        %10 = icmp ne %5, %7 : i1\n  %11 = and %4, %10 : i1\n  \
        %12 = or %9, %11 : i1\n  %13 = undef : i4\n  %14 = mux %12, %13, %7 : i4\n  \
        %15 = or %0, %2, %4 : i1\n  %16 = tristate %15, %14 : i4\n  output \"y\" %16\n}\n";
    assert_eq!(print(&ir, &Design::new()), want);
}

#[test]
fn a_merge_needs_two_drivers() {
    let one = Driver {
        en: ValueId::new(0),
        data: ValueId::new(1),
    };
    for drivers in [&[][..], &[one]] {
        let e = merge(drivers, 1, &mut |_| panic!("an op was built")).unwrap_err();
        assert_eq!(e.code(), RTL0252);
    }
}

#[test]
fn drivers_of_the_same_bits_are_a_group() {
    let writes = [
        // Two drivers of the same bits, in any order; a third of other bits is alone.
        (1, 0, 4, 7),
        (1, 0, 4, 2),
        (1, 4, 8, 7),
        // The same bits of another net.
        (0, 0, 4, 2),
        // Overlapping but different bits: no group.
        (2, 0, 4, 1),
        (2, 2, 4, 3),
        // A driver that writes its bits twice, alone and beside another.
        (3, 0, 1, 5),
        (3, 0, 1, 5),
        (4, 0, 1, 6),
        (4, 0, 1, 8),
        (4, 0, 1, 6),
        // Two drivers that each write their bits twice: the last of them is named.
        (5, 0, 1, 2),
        (5, 0, 1, 2),
        (5, 0, 1, 9),
        (5, 0, 1, 9),
    ];
    let group = |net, hi, drivers: &[u32], twice| Group {
        net,
        lo: 0,
        hi,
        drivers: drivers.to_vec(),
        twice,
    };
    assert_eq!(
        groups(writes.into_iter()),
        [
            group(1, 4, &[2, 7], None),
            group(3, 1, &[5], Some(5)),
            group(4, 1, &[6, 8], Some(6)),
            group(5, 1, &[2, 9], Some(9)),
        ]
    );
}

/// A module with a tri-state output, one below a second module, and outputs without an enable.
#[test]
fn a_module_exports_the_enable_of_a_tristate_output() {
    let (mut ir, m, _, value) = bus(2, 4);
    ir.add_op(m, OpSpec::Output { name: "w", value }, None, None)
        .unwrap();
    let name = |ir: &WordIr, o: OpId| ir.str(StrId::new(ir.op_attr(o)[0])).to_owned();
    let tri = BTreeSet::from(["y".to_owned(), "w".to_owned()]);
    let (ports, taken) = export_enables(&mut ir, m, &tri, &BTreeMap::new()).unwrap();
    assert_eq!(ports, [("y".to_owned(), 2), ("w".to_owned(), 3)]);
    assert!(taken.is_empty());
    let last = *ir.ops_of(m).last().unwrap();
    assert_eq!(name(&ir, last), "w#en");
    let tristate = ir
        .ops_of(m)
        .into_iter()
        .rev()
        .find(|o| ir.op_kind(*o) == OpKind::Tristate);
    assert_eq!(ir.op_args(last)[0], ir.op_args(tristate.unwrap())[0]);
    // The name is taken now, and nothing is added.
    let again = export_enables(&mut ir, m, &tri, &BTreeMap::new()).unwrap();
    assert_eq!(again, (Vec::new(), tri));

    // One level up: the output of the instance has the enable port as its enable, and only when
    // the module below is known to export it.
    let up = ir.add_module("up").unwrap();
    let args: Vec<ValueId> = [1, 4, 1, 4]
        .iter()
        .enumerate()
        .map(|(k, width)| {
            let name = &format!("i{k}");
            let op = ir.add_op(
                up,
                OpSpec::Input {
                    name,
                    width: *width,
                },
                None,
                None,
            );
            ValueId::new(ir.op_results(op.unwrap()).start)
        })
        .collect();
    let inst = OpSpec::Inst {
        callee: m,
        name: "u",
        args: &args,
    };
    let inst = ir.add_op(up, inst, None, None).unwrap();
    let out = ValueId::new(ir.op_results(inst).start);
    // The second output has its enable at position 3, which is not the one after it.
    let second = ValueId::new(out.raw() + 1);
    for (name, value) in [("z", out), ("plain", args[1]), ("z2", second)] {
        ir.add_op(up, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }
    let tri = BTreeSet::from(["z".to_owned(), "plain".to_owned(), "z2".to_owned()]);
    let none = export_enables(&mut ir, up, &tri, &BTreeMap::new()).unwrap();
    assert_eq!(none, (Vec::new(), BTreeSet::new()));
    let below = BTreeMap::from([(m.raw(), vec![Some(2), Some(3), None, None])]);
    let (ports, _) = export_enables(&mut ir, up, &tri, &below).unwrap();
    assert_eq!(ports, [("z".to_owned(), 3), ("z2".to_owned(), 4)]);
    let ops = ir.ops_of(up);
    for (op, port, en) in [(ops.len() - 2, "z#en", 2), (ops.len() - 1, "z2#en", 3)] {
        assert_eq!(name(&ir, ops[op]), port);
        assert_eq!(ir.op_args(ops[op]), [ValueId::new(out.raw() + en)]);
    }
}

/// The name of an `inout` port is taken like that of an input or an output: a second port of
/// that name is `WRD0105`.
#[test]
fn an_inout_port_named_like_the_enable_port_blocks_the_export() {
    let (mut ir, m, ..) = bus(2, 4);
    ir.add_inout(m, "y#en", 1).unwrap();
    let before = ir.clone();
    let tri = BTreeSet::from(["y".to_owned()]);
    let got = export_enables(&mut ir, m, &tri, &BTreeMap::new()).unwrap();
    assert_eq!(got, (Vec::new(), tri));
    assert!(ir.content_eq(&before));
}

#[test]
fn the_diagnostics_name_the_net_the_bits_and_the_drivers() {
    let site = |what, start| Site {
        what,
        at: Location::Span {
            file: "a.vhd".to_owned(),
            start,
            end: start + 5,
        },
    };
    let note = merged(
        "bus",
        (2, 6),
        &[site("the driver `a`", 1), site("the driver `b`", 9)],
    );
    assert_eq!(note.code(), RTL0247);
    assert_eq!(
        note.message,
        "bits [5:2] of `bus` have 2 tri-state drivers; the enabled drivers give their data, and they are a free value when no driver is enabled or two enabled drivers differ: the driver `a` at a.vhd:1..6, the driver `b` at a.vhd:9..14"
    );
    let places = [site("", 1).at, site("", 9).at];
    assert_eq!(note.locations, places);
    let drivers = [site("the driver `a`", 1), site("the driver `b`", 9)];
    let e = conflict(RTL0245, "bus", (2, 6), drivers);
    assert_eq!(e.locations, places);
    assert_eq!(e.code(), RTL0245);
    assert_eq!(
        e.message,
        "bits [5:2] of `bus` have more than one tri-state driver: the driver `a` at a.vhd:1..6 and the driver `b` at a.vhd:9..14"
    );
    assert_eq!(
        e.payload,
        serde_json::json!({ "variable": "bus", "low": 2, "high": 6 })
    );
}
