//! Values between the core and Tcl.
//!
//! A core value becomes Tcl text: a map is a dict in key order, a list a list, a bool `1` or
//! `0`, null the empty string, an integer its decimal text and a float the shortest text that
//! reads back to the same bits (always with a `.` or an exponent, so it stays a float). Tcl text
//! becomes a core value by the type of the parameter it is passed to; a map with named fields
//! is JSON text or a Tcl dict whose values follow the types of the fields.

use craft_api::knob::KnobType;
use craft_tclcore::{OutOfRange, float_text, int_of as int};
use molt_forked::Value as Tcl;
use molt_forked::dict::dict_new;
use sc_app::script::{ParamType, Value};

/// The Tcl value of `v`.
#[must_use]
pub fn to_tcl(v: &Value) -> Tcl {
    match v {
        Value::Null => Tcl::empty(),
        Value::Bool(b) => Tcl::from(i64::from(*b)),
        Value::Int(i) => Tcl::from(*i),
        Value::Float(f) => Tcl::from(float_text(*f)),
        Value::Str(s) => Tcl::from(s.as_str()),
        Value::List(l) => Tcl::from(l.iter().map(to_tcl).collect::<Vec<Tcl>>()),
        Value::Map(m) => {
            let mut d = dict_new();
            for (k, v) in m {
                d.insert(Tcl::from(k.as_str()), to_tcl(v));
            }
            Tcl::from(d)
        }
    }
}

/// The core value of the Tcl text `v` for a parameter of type `ty`. Text that does not read as
/// the type stays a string, so the call table names the type it wants (`APP1305`).
///
/// # Errors
/// An integer outside the range of a script integer, anywhere in `v`.
pub fn from_tcl(ty: &ParamType, v: &Tcl) -> Result<Value, OutOfRange> {
    let text = || Value::Str(v.as_str().to_owned());
    Ok(match ty {
        ParamType::Bool => v.as_bool().map_or_else(|_| text(), Value::Bool),
        ParamType::Integer => int(v)?.map_or_else(text, Value::Int),
        ParamType::Number => match int(v)? {
            Some(i) => Value::Int(i),
            None => v.as_float().map_or_else(|_| text(), Value::float),
        },
        ParamType::String | ParamType::Choice(_) => text(),
        ParamType::List(item) => match v.as_list() {
            Ok(items) => Value::List(
                items
                    .iter()
                    .map(|x| from_tcl(item, x))
                    .collect::<Result<_, _>>()?,
            ),
            Err(_) => text(),
        },
        ParamType::Object(fields) => match json(v) {
            Some(j) => j,
            None => match v.as_dict() {
                Ok(d) => {
                    let mut m = Vec::with_capacity(d.len());
                    for (k, x) in d.iter() {
                        let key = k.as_str().to_owned();
                        // A key that is no field stays text, so the call table names it.
                        let value = match fields.iter().find(|f| f.name == key) {
                            Some(f) => from_tcl(&f.ty, x)?,
                            None => Value::Str(x.as_str().to_owned()),
                        };
                        m.push((key, value));
                    }
                    Value::Map(m)
                }
                Err(_) => text(),
            },
        },
        ParamType::Json => json(v).unwrap_or_else(text),
    })
}

/// The core value of the Tcl text `v` for a knob of type `ty`: a bool, an integer, a number, a
/// Tcl list for a list knob and a Tcl dict for a map knob. Text that does not read as the type,
/// and the value of an unknown knob (`None`), stay a string, so the core names the knob and the
/// type it wants (`API0004`, `APP0201`, `APP1326`).
#[must_use]
pub fn knob_from_tcl(ty: Option<&KnobType>, v: &Tcl) -> Value {
    let text = || Value::Str(v.as_str().to_owned());
    let strings = |items: &[Tcl]| {
        items
            .iter()
            .map(|x| Value::Str(x.as_str().to_owned()))
            .collect()
    };
    match ty {
        Some(KnobType::Bool) => v.as_bool().map_or_else(|_| text(), Value::Bool),
        Some(KnobType::Int { .. }) => match int(v) {
            Ok(Some(i)) => Value::Int(i),
            _ => text(),
        },
        Some(KnobType::Float { .. }) => match int(v) {
            Ok(Some(i)) => Value::Int(i),
            _ => v.as_float().map_or_else(|_| text(), Value::float),
        },
        Some(KnobType::List) => v
            .as_list()
            .map_or_else(|_| text(), |l| Value::List(strings(&l))),
        Some(KnobType::Map { .. }) => v.as_dict().map_or_else(
            |_| text(),
            |d| {
                Value::Map(
                    d.iter()
                        .map(|(k, x)| (k.as_str().to_owned(), Value::Str(x.as_str().to_owned())))
                        .collect(),
                )
            },
        ),
        Some(KnobType::Choice { .. }) | None => text(),
    }
}

/// The value of the JSON text `v`, if it is JSON.
fn json(v: &Tcl) -> Option<Value> {
    serde_json::from_str::<serde_json::Value>(v.as_str())
        .ok()
        .and_then(|j| Value::from_json(&j).ok())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn floats_read_back_to_the_same_bits() {
        for f in [
            0.1,
            1.0 / 3.0,
            5.0,
            1e300,
            -2.5e-310,
            f64::MIN_POSITIVE,
            123_456_789.012_345_68,
            1e16,
        ] {
            let t = to_tcl(&Value::Float(f));
            let back = from_tcl(&ParamType::Number, &t).unwrap();
            let Value::Float(g) = back else {
                panic!("{f} read back as {back:?} from {}", t.as_str())
            };
            assert_eq!(g.to_bits(), f.to_bits(), "{}", t.as_str());
        }
        assert_eq!(to_tcl(&Value::Float(5.0)).as_str(), "5.0");
        assert_eq!(to_tcl(&Value::Float(0.1)).as_str(), "0.1");
    }

    #[test]
    fn a_nested_value_round_trips_by_its_types() {
        let v = Value::List(vec![
            Value::List(vec![Value::Int(1), Value::Float(2.5)]),
            Value::List(vec![]),
            Value::List(vec![Value::Int(-3)]),
        ]);
        let ty = ParamType::List(Box::new(ParamType::List(Box::new(ParamType::Number))));
        assert_eq!(from_tcl(&ty, &to_tcl(&v)).unwrap(), v);
        let names = Value::List(vec![Value::Str("a b".into()), Value::Str("{x}".into())]);
        let ty = ParamType::List(Box::new(ParamType::String));
        assert_eq!(from_tcl(&ty, &to_tcl(&names)).unwrap(), names);
    }

    #[test]
    fn a_map_is_a_dict_in_key_order() {
        let v = Value::Map(vec![
            ("z".into(), Value::Int(1)),
            (
                "a".into(),
                Value::Map(vec![("y".into(), Value::Bool(true))]),
            ),
            ("m".into(), Value::Null),
        ]);
        let t = to_tcl(&v);
        assert_eq!(t.as_str(), "z 1 a {y 1} m {}");
        let d = t.as_dict().unwrap();
        let keys: Vec<&str> = d.keys().map(Tcl::as_str).collect();
        assert_eq!(keys, ["z", "a", "m"]);
    }

    #[test]
    fn integers_outside_i64_are_out_of_range() {
        let big = Tcl::from("9223372036854775808");
        assert_eq!(
            from_tcl(&ParamType::Integer, &big),
            Err(OutOfRange("9223372036854775808".into()))
        );
        let list = Tcl::from("1 -9223372036854775809");
        let ty = ParamType::List(Box::new(ParamType::Integer));
        assert!(from_tcl(&ty, &list).is_err());
        assert_eq!(
            from_tcl(&ParamType::Integer, &Tcl::from("-9223372036854775808")),
            Ok(Value::Int(i64::MIN))
        );
        assert_eq!(
            from_tcl(&ParamType::Integer, &Tcl::from("abc")),
            Ok(Value::Str("abc".into()))
        );
    }

    #[test]
    fn a_map_with_fields_takes_a_dict_or_json_text() {
        use sc_app::script::Field;
        let field = |name: &str, ty| Field {
            name: name.into(),
            ty,
            nullable: false,
            required: true,
        };
        let ty = ParamType::List(Box::new(ParamType::Object(vec![
            field("name", ParamType::String),
            field("n", ParamType::Integer),
            field("pins", ParamType::List(Box::new(ParamType::String))),
        ])));
        let want = Value::List(vec![
            Value::Map(vec![
                ("name".into(), Value::Str("VPWR".into())),
                ("n".into(), Value::Int(2)),
                (
                    "pins".into(),
                    Value::List(vec![Value::Str("A".into()), Value::Str("B".into())]),
                ),
            ]),
            Value::Map(vec![("extra".into(), Value::Str("1".into()))]),
        ]);
        let dicts = Tcl::from("{name VPWR n 2 pins {A B}} {extra 1}");
        assert_eq!(from_tcl(&ty, &dicts).unwrap(), want);
        let json = Tcl::from(r#"{{"name": "VPWR", "n": 2, "pins": ["A", "B"]}} {{"extra": "1"}}"#);
        assert_eq!(from_tcl(&ty, &json).unwrap(), want);
        // Not a dict: text, so the call table names the type.
        let one = ParamType::Object(vec![field("n", ParamType::Integer)]);
        assert_eq!(
            from_tcl(&one, &Tcl::from("a b c")).unwrap(),
            Value::Str("a b c".into())
        );
    }

    #[test]
    fn json_parameters_take_json_text() {
        assert_eq!(
            from_tcl(&ParamType::Json, &Tcl::from(r#"{"a": [1, 2.5]}"#)).unwrap(),
            Value::Map(vec![(
                "a".into(),
                Value::List(vec![Value::Int(1), Value::Float(2.5)])
            )])
        );
        assert_eq!(
            from_tcl(&ParamType::Json, &Tcl::from("plain")).unwrap(),
            Value::Str("plain".into())
        );
    }
}
