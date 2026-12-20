use super::*;

/// Two endpoints of 8e12 ps each: every slack fits 64 bits at `TNS_SCALE` (it holds 8.7e12 ps),
/// their sum does not.
#[test]
fn the_total_negative_slack_is_wider_than_one_slack() {
    let mut s = Side::build(vec![Some(-8.0e12), Some(-8.0e12), Some(5.0)]).unwrap();
    assert_eq!(TNS_SCALE.to_f64_wide(s.tns), -1.6e13);
    assert!(i64::try_from(s.tns).is_err());
    // An endpoint that changes takes its old term out and puts the new one in.
    s.put(0, Some(-1.0)).unwrap();
    assert_eq!(TNS_SCALE.to_f64_wide(s.tns), -8.0e12 - 1.0);
    s.put(1, None).unwrap();
    assert_eq!(TNS_SCALE.to_f64_wide(s.tns), -1.0);
    assert_eq!(s.wns(), Some(-1.0));
    // A slack outside the scale is still an error.
    let e = Side::build(vec![Some(-1.0e13)]).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
}
