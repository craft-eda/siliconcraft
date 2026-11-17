//! Values: outputs are dicts in key order, floats read back to the same bits, and a nested
//! output passes back into a call.

use sc_app::session::CancelHandle;

use crate::{registry, run_tcl};

#[test]
fn a_nested_output_round_trips_through_tcl() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
set r [t.echo -nums {0.1 -2.5e-310 1e300 5.0 3} -words {{a b} c {}} -n 7 -flag]
print [dict keys $r]
print [dict keys [dict get $r inner]]
print [dict get $r inner nums]
print [dict get $r inner half]
print \"flag [dict get $r flag] none <[dict get $r none]>\"
set i [dict get $r inner]
t.echo -nums [dict get $i nums] -words [dict get $i words] -n [dict get $r n] \\
    -flag [dict get $r flag] -label back
",
    );
    assert_eq!(r.report.error, None);
    assert_eq!(
        r.printed(),
        [
            "n flag inner none",
            "words nums half",
            "0.1 -2.5e-310 1e300 5.0 3.0",
            "3.5",
            "flag 1 none <>",
        ]
    );
    let outputs = &r.report.report.outputs;
    assert_eq!(outputs.len(), 2);
    // The output that went through Tcl and back is the same JSON, floats to the bit.
    assert_eq!(outputs[0].1, outputs[1].1);
    let nums = outputs[1].1["inner"]["nums"].as_array().unwrap();
    let bits: Vec<u64> = nums.iter().map(|n| n.as_f64().unwrap().to_bits()).collect();
    let want: Vec<u64> = [0.1, -2.5e-310, 1e300, 5.0, 3.0]
        .iter()
        .map(|f: &f64| f.to_bits())
        .collect();
    assert_eq!(bits, want);
}

#[test]
fn an_integer_outside_i64_is_app1321_naming_the_parameter() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "t.echo -nums {} -words {} -n 9223372036854775808\n",
    );
    let e = r.report.error.unwrap();
    assert_eq!(e.code(), "APP1321");
    assert_eq!(
        e.diagnostic().message,
        "parameter `n` of `t.echo` takes integers from -2^63 to 2^63 - 1, not \
         9223372036854775808"
    );
}

#[test]
fn a_value_of_the_wrong_type_is_the_core_s_app1305() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "t.grow -n many\n",
    );
    let e = r.report.error.unwrap();
    assert_eq!(e.code(), "APP1305");
    assert!(
        e.diagnostic().message.contains("`n`"),
        "{}",
        e.diagnostic().message
    );
}
