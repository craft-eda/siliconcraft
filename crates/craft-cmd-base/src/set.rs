//! Parsing `--set name=value` arguments and TOML knob values.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;

use crate::codes;

/// Parses a `--set name=value` argument.
///
/// The value is read as a TOML value. A bare word that is no TOML value is a string.
/// A table of strings is a `Map` knob value and an array of strings is a `List` knob value
/// (`--set 'synth.dont_use=["a*", "b?"]'`, quoted for the shell). The name is not checked here.
///
/// # Errors
/// `APP0202` if the argument has no `=`. `APP0203` if the value is a date, a time, an
/// array with an entry that is not a string, a non-finite float or a table with values that
/// are not strings.
pub fn parse_set(arg: &str) -> Result<(String, KnobValue), Diagnostic> {
    let Some((name, text)) = arg.split_once('=') else {
        return Err(Diagnostic::new(
            codes::SET_FORM,
            format!("`--set {arg}` has no `=`; write `--set name=value`"),
        ));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(Diagnostic::new(
            codes::SET_FORM,
            format!("`--set {arg}` has an empty knob name; write `--set name=value`"),
        ));
    }
    let value = match toml::from_str::<toml::Table>(&format!("v = {text}")) {
        Ok(mut t) if t.len() == 1 => t.remove("v").unwrap_or_else(|| text.into()),
        _ => toml::Value::String(text.trim().to_owned()),
    };
    Ok((name.to_owned(), knob_value(name, &value)?))
}

/// Converts a TOML value to a knob value. The name is for messages.
///
/// # Errors
/// `APP0203` for a date, a time, an array with an entry that is not a string, a non-finite
/// float or a table with values that are not strings.
pub fn knob_value(name: &str, v: &toml::Value) -> Result<KnobValue, Diagnostic> {
    let bad = |what: &str| {
        Err(Diagnostic::new(
            codes::KNOB_VALUE,
            format!("knob `{name}` has {what}, which is not a knob value"),
        ))
    };
    match v {
        toml::Value::Boolean(b) => Ok(KnobValue::Bool(*b)),
        toml::Value::Integer(i) => Ok(KnobValue::Int(*i)),
        toml::Value::Float(f) if f.is_finite() => Ok(KnobValue::Float(*f)),
        toml::Value::Float(_) => bad("a non-finite float"),
        toml::Value::String(s) => Ok(KnobValue::Str(s.clone())),
        toml::Value::Datetime(_) => bad("a date or time"),
        toml::Value::Array(items) => {
            let mut list = Vec::with_capacity(items.len());
            for (i, x) in items.iter().enumerate() {
                let Some(s) = x.as_str() else {
                    return bad(&format!(
                        "an array with an entry that is not a string (#{i})"
                    ));
                };
                list.push(s.to_owned());
            }
            Ok(KnobValue::List(list))
        }
        toml::Value::Table(t) => {
            let mut m = BTreeMap::new();
            for (k, x) in t {
                let Some(s) = x.as_str() else {
                    return bad(&format!(
                        "a table with a value that is not a string (`{k}`)"
                    ));
                };
                m.insert(k.clone(), s.to_owned());
            }
            Ok(KnobValue::Map(m))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code<T: std::fmt::Debug>(r: Result<T, Diagnostic>) -> String {
        r.unwrap_err().code().as_str().to_owned()
    }

    #[test]
    fn parse_set_forms() {
        assert_eq!(
            parse_set("demo.density=0.5").unwrap(),
            ("demo.density".into(), KnobValue::Float(0.5))
        );
        assert_eq!(
            parse_set("kernel.backend.demo=gpu").unwrap(),
            ("kernel.backend.demo".into(), KnobValue::Str("gpu".into()))
        );
        let mut map = BTreeMap::new();
        map.insert("DB0001".into(), "deny".into());
        assert_eq!(
            parse_set("diag.policy={DB0001=\"deny\"}").unwrap(),
            ("diag.policy".into(), KnobValue::Map(map))
        );
        assert_eq!(
            parse_set("diag.deny_warnings=true").unwrap().1,
            KnobValue::Bool(true)
        );
        assert_eq!(code(parse_set("nope")), "APP0202");
        assert_eq!(code(parse_set("=5")), "APP0202");
        assert_eq!(code(parse_set("  =5")), "APP0202");
        let d = parse_set("x={a=1}").unwrap_err();
        assert_eq!(d.code().as_str(), "APP0203");
        assert!(d.message.contains("`x`") && d.message.contains("`a`"));
        assert_eq!(code(parse_set("x=nan")), "APP0203");
        assert_eq!(code(parse_set("x=[1]")), "APP0203");
        assert_eq!(code(parse_set("x=[\"a\", 2]")), "APP0203");
        let d = parse_set("x=[\"a\", 2]").unwrap_err();
        assert!(d.message.contains("`x`") && d.message.contains("#1"));
        assert_eq!(
            parse_set("synth.dont_use=[\"b*\", \"a?\"]").unwrap(),
            (
                "synth.dont_use".into(),
                KnobValue::List(vec!["b*".into(), "a?".into()])
            )
        );
        assert_eq!(parse_set("x=[]").unwrap().1, KnobValue::List(Vec::new()));
        let d = parse_set("run.seed=1979-05-27").unwrap_err();
        assert_eq!(d.code().as_str(), "APP0203");
        assert!(d.message.contains("`run.seed`"));
    }
}
