//! The values a script call returns and takes.

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use serde_json::Value as Json;

use crate::codes;

/// `f` with `-0.0` made `0.0`.
fn positive_zero(f: f64) -> f64 {
    if f.to_bits() == (-0.0f64).to_bits() {
        0.0
    } else {
        f
    }
}

/// A script value: what a command returns (its output JSON, the same as `--print-output`)
/// and what a call passes. A front end converts it to and from the types of its language.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// No value (JSON `null`).
    Null,
    /// A bool.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A float. Never `-0.0` when made by [`Value::float`] or [`Value::from_json`].
    Float(f64),
    /// A string.
    Str(String),
    /// A list.
    List(Vec<Value>),
    /// A map from names to values, in the order of the output (the field order of the
    /// output schema).
    Map(Vec<(String, Value)>),
}

impl Value {
    /// A float, with `-0.0` made `0.0`.
    #[must_use]
    pub fn float(f: f64) -> Value {
        Value::Float(positive_zero(f))
    }

    /// The value of a command output. Floats keep their bits (the output is converted in
    /// memory, never through text); `-0.0` becomes `0.0`.
    ///
    /// # Errors
    /// `APP1313` for an integer above `i64::MAX`.
    pub fn from_json(v: &Json) -> Result<Value, Diagnostic> {
        Ok(match v {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else if n.is_u64() {
                    return Err(Diagnostic::new(
                        codes::SCRIPT_VALUE_RANGE,
                        format!("the integer {n} does not fit a script integer"),
                    ));
                } else {
                    Value::float(n.as_f64().unwrap_or_default())
                }
            }
            Json::String(s) => Value::Str(s.clone()),
            Json::Array(a) => {
                Value::List(a.iter().map(Value::from_json).collect::<Result<_, _>>()?)
            }
            Json::Object(m) => Value::Map(
                m.iter()
                    .map(|(k, v)| Ok((k.clone(), Value::from_json(v)?)))
                    .collect::<Result<_, Diagnostic>>()?,
            ),
        })
    }

    /// The value as JSON, for the parameters of a command.
    ///
    /// # Errors
    /// Why the value has no JSON form: a float that is not finite, or a map that holds a
    /// name twice.
    pub fn to_json(&self) -> Result<Json, String> {
        Ok(match self {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Int(i) => Json::from(*i),
            Value::Float(f) => Json::Number(
                serde_json::Number::from_f64(positive_zero(*f))
                    .ok_or_else(|| format!("the float {f} is not finite"))?,
            ),
            Value::Str(s) => Json::String(s.clone()),
            Value::List(l) => Json::Array(l.iter().map(Value::to_json).collect::<Result<_, _>>()?),
            Value::Map(m) => {
                let mut out = serde_json::Map::new();
                for (k, v) in m {
                    if out.insert(k.clone(), v.to_json()?).is_some() {
                        return Err(format!("the map holds the name `{k}` twice"));
                    }
                }
                Json::Object(out)
            }
        })
    }

    /// The value of a knob: a map knob in name order, a list knob in its order, an unset
    /// optional knob as `Null`.
    #[must_use]
    pub fn from_knob(v: &KnobValue) -> Value {
        match v {
            KnobValue::Bool(b) => Value::Bool(*b),
            KnobValue::Int(i) => Value::Int(*i),
            KnobValue::Float(f) => Value::float(*f),
            KnobValue::Str(s) => Value::Str(s.clone()),
            KnobValue::Map(m) => Value::Map(
                m.iter()
                    .map(|(k, v)| (k.clone(), Value::Str(v.clone())))
                    .collect(),
            ),
            KnobValue::List(l) => Value::List(l.iter().cloned().map(Value::Str).collect()),
            KnobValue::Unset => Value::Null,
        }
    }

    /// The field `key` of a map.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The name of the kind of the value, for messages.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "a bool",
            Value::Int(_) => "an integer",
            Value::Float(_) => "a float",
            Value::Str(_) => "a string",
            Value::List(_) => "a list",
            Value::Map(_) => "a map",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_floats_keep_their_bits_and_negative_zero_is_zero() {
        for f in [0.1, 1.0 / 3.0, f64::MIN_POSITIVE, 1e300, -2.5e-310] {
            let v = Value::from_json(&serde_json::json!(f)).unwrap();
            let Value::Float(g) = v else { panic!("{v:?}") };
            assert_eq!(g.to_bits(), f.to_bits());
        }
        let v = Value::from_json(&serde_json::json!(-0.0)).unwrap();
        assert_eq!(v, Value::Float(0.0));
        let Value::Float(z) = v else { panic!() };
        assert!(z.is_sign_positive());
    }

    #[test]
    fn maps_keep_the_output_order() {
        let j: Json =
            serde_json::from_str(r#"{"z":1,"a":[true,null,"s"],"m":{"y":2,"b":3}}"#).unwrap();
        let v = Value::from_json(&j).unwrap();
        let Value::Map(m) = &v else { panic!() };
        let keys: Vec<&str> = m.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["z", "a", "m"]);
        assert_eq!(v.to_json().unwrap(), j);
        assert_eq!(
            serde_json::to_string(&v.to_json().unwrap()).unwrap(),
            r#"{"z":1,"a":[true,null,"s"],"m":{"y":2,"b":3}}"#
        );
    }

    #[test]
    fn a_large_integer_is_app1313() {
        let e = Value::from_json(&serde_json::json!(u64::MAX)).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1313");
        assert!(e.message.contains(&u64::MAX.to_string()), "{}", e.message);
    }

    #[test]
    fn bad_json_values_are_refused() {
        assert_eq!(
            Value::Float(f64::NAN).to_json().unwrap_err(),
            "the float NaN is not finite"
        );
        let twice = Value::Map(vec![("a".into(), Value::Null), ("a".into(), Value::Null)]);
        assert_eq!(
            twice.to_json().unwrap_err(),
            "the map holds the name `a` twice"
        );
    }
}
