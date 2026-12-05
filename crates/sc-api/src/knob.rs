//! Knob schema types: typed, documented tuning parameters.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::command::Stability;
use crate::diag::Diagnostic;

/// Whether knob `name` belongs to namespace `ns` (exact match or `ns.<rest>`).
#[must_use]
pub fn in_namespace(name: &str, ns: &str) -> bool {
    name == ns || (name.starts_with(ns) && name.as_bytes().get(ns.len()) == Some(&b'.'))
}

/// A knob value. TOML and JSON read and write it as a plain value.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum KnobValue {
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A string (one of the choices of a choice knob).
    Str(String),
    /// A table from any key to one of the allowed values.
    Map(BTreeMap<String, String>),
    /// A list of strings, in the order given.
    List(Vec<String>),
    /// No value: the default of an optional knob (`Option<f64>` field of `knobs!`). A command
    /// that needs the value reports its own diagnostic; no value is ever made up. A file
    /// cannot write it (TOML has no null); a knob accepts it only when its default is it.
    Unset,
}

impl From<i64> for KnobValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for KnobValue {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}

/// The type of a knob, with its allowed values.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum KnobType {
    /// A boolean.
    Bool,
    /// An integer in `min..=max`.
    Int {
        /// Smallest allowed value (inclusive).
        min: i64,
        /// Largest allowed value (inclusive).
        max: i64,
    },
    /// A float in `min..=max`. NaN is never in range.
    Float {
        /// Smallest allowed value (inclusive).
        min: f64,
        /// Largest allowed value (inclusive).
        max: f64,
    },
    /// One of a list of strings.
    Choice {
        /// The allowed strings.
        values: Vec<String>,
    },
    /// A table from any key to one of `values`.
    Map {
        /// The allowed table values.
        values: Vec<String>,
    },
    /// A list of strings. The order is kept. What a string means is checked by the command
    /// that reads the knob.
    List,
}

impl KnobType {
    /// The allowed range of an integer or float knob as text: `any` for the whole range of
    /// the type (declared with `any`), else `min to max`. `None` for other types.
    #[must_use]
    pub fn range_text(&self) -> Option<String> {
        match self {
            Self::Int { min, max } if (*min, *max) == (i64::MIN, i64::MAX) => Some("any".into()),
            Self::Float { min, max } if (*min, *max) == (f64::MIN, f64::MAX) => Some("any".into()),
            Self::Int { min, max } => Some(format!("{min} to {max}")),
            Self::Float { min, max } => Some(format!("{min} to {max}")),
            _ => None,
        }
    }
}

/// Where a knob default comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    /// A published source, as a citation.
    Literature(String),
    /// Measured on a named benchmark.
    Measured(String),
    /// Proposed here, not yet backed by a source.
    Proposed,
}

impl fmt::Display for Provenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literature(c) => write!(f, "literature:{c}"),
            Self::Measured(b) => write!(f, "measured:{b}"),
            Self::Proposed => f.write_str("proposed"),
        }
    }
}

impl Serialize for Provenance {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Provenance {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s == "proposed" {
            Ok(Self::Proposed)
        } else if let Some(c) = s.strip_prefix("literature:") {
            Ok(Self::Literature(c.to_owned()))
        } else if let Some(b) = s.strip_prefix("measured:") {
            Ok(Self::Measured(b.to_owned()))
        } else {
            Err(serde::de::Error::custom(format!(
                "bad provenance `{s}`: expected `literature:<citation>`, `measured:<benchmark>` or `proposed`"
            )))
        }
    }
}

impl JsonSchema for Provenance {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Provenance".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "`literature:<citation>`, `measured:<benchmark>` or `proposed`."
        })
    }
}

/// How a knob affects results.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KnobClass {
    /// Can change results. Recorded in `config.lock` and hashed.
    Semantic,
    /// Cannot change results. Stored in `config.local`, never hashed.
    NonSemantic,
    /// A semantic boolean knob that lets one kernel give up determinism. Its
    /// name is `kernel.nondeterministic.<kernel>`.
    OptOut,
}

impl KnobClass {
    /// True for `Semantic` and `OptOut`.
    #[must_use]
    pub fn is_semantic(self) -> bool {
        matches!(self, Self::Semantic | Self::OptOut)
    }
}

/// The definition of one knob.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct KnobDef {
    /// The dotted knob name, for example `place.global.density`.
    pub name: String,
    /// One-line description.
    pub doc: String,
    /// The type and allowed values.
    pub ty: KnobType,
    /// The default value.
    pub default: KnobValue,
    /// Where the default comes from.
    pub provenance: Provenance,
    /// Stability tier.
    pub stability: Stability,
    /// How the knob affects results.
    pub class: KnobClass,
}

impl KnobDef {
    /// Checks `v` against the knob type and returns it coerced to that type
    /// (an `Int` becomes a `Float` for a float knob if exact, `-0.0` becomes
    /// `0.0`, nothing else converts). Non-finite floats are always rejected.
    ///
    /// # Errors
    /// Returns `API0004` naming the knob, the expected type and the range or
    /// choices if `v` does not fit.
    pub fn check(&self, v: &KnobValue) -> Result<KnobValue, Diagnostic> {
        let ok = match (&self.ty, v) {
            (KnobType::Bool, KnobValue::Bool(_)) | (KnobType::List, KnobValue::List(_)) => {
                Some(v.clone())
            }
            (KnobType::Float { .. }, KnobValue::Unset) if self.default == KnobValue::Unset => {
                Some(KnobValue::Unset)
            }
            (KnobType::Int { min, max }, KnobValue::Int(i)) if (min..=max).contains(&i) => {
                Some(v.clone())
            }
            (KnobType::Float { min, max }, KnobValue::Float(f))
                if f.is_finite() && (min..=max).contains(&f) =>
            {
                // `-0.0` and `0.0` hash differently, so store one form.
                Some(KnobValue::Float(if *f == 0.0 { 0.0 } else { *f }))
            }
            (KnobType::Float { min, max }, KnobValue::Int(i)) if i.unsigned_abs() <= 1 << 53 => {
                // Exact for |i| <= 2^53.
                #[allow(clippy::cast_precision_loss)]
                let f = *i as f64;
                (*min..=*max).contains(&f).then_some(KnobValue::Float(f))
            }
            (KnobType::Choice { values }, KnobValue::Str(s)) if values.contains(s) => {
                Some(v.clone())
            }
            (KnobType::Map { values }, KnobValue::Map(m))
                if m.values().all(|x| values.contains(x)) =>
            {
                Some(v.clone())
            }
            _ => None,
        };
        ok.ok_or_else(|| {
            Diagnostic::new(
                crate::diag::API0004,
                format!(
                    "knob `{}` expects {}, got {}",
                    self.name,
                    self.expected(),
                    describe(v)
                ),
            )
        })
    }

    fn expected(&self) -> String {
        match &self.ty {
            KnobType::Bool => "a boolean".into(),
            KnobType::Int { min, max } => match self.ty.range_text().as_deref() {
                Some("any") => "an integer".into(),
                _ => format!("an integer in {min}..={max}"),
            },
            KnobType::Float { min, max } => match self.ty.range_text().as_deref() {
                Some("any") => "a finite number".into(),
                _ => format!("a number in {min}..={max}"),
            },
            KnobType::Choice { values } if values.is_empty() => {
                "a type and constraint that match (the declared constraint does not fit the field type)".into()
            }
            KnobType::Choice { values } => format!("one of [{}]", values.join(", ")),
            KnobType::Map { values } => {
                format!("a table whose values are in [{}]", values.join(", "))
            }
            KnobType::List => "a list of strings".into(),
        }
    }
}

fn describe(v: &KnobValue) -> String {
    match v {
        KnobValue::Bool(b) => format!("boolean {b}"),
        KnobValue::Int(i) => format!("integer {i}"),
        KnobValue::Float(f) => format!("number {f}"),
        KnobValue::Str(s) => format!("string \"{s}\""),
        KnobValue::Map(m) => format!("a table with {} entries", m.len()),
        KnobValue::List(l) => format!("a list with {} entries", l.len()),
        KnobValue::Unset => "no value".into(),
    }
}

/// Resolved knob values by name, and the names that a flow table, a step table or `--set`
/// gave (the others hold their default). The names given are no part of the values: equality,
/// the text form and the schema leave them out.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default)]
#[serde(transparent)]
pub struct KnobValues {
    values: BTreeMap<String, KnobValue>,
    #[serde(skip)]
    given: std::collections::BTreeSet<String>,
    /// The options of a pass overlay and whether each was read ([`KnobValues::with_options`]).
    #[serde(skip)]
    #[schemars(skip)]
    watch: Option<Arc<Mutex<BTreeMap<String, bool>>>>,
}

impl PartialEq for KnobValues {
    fn eq(&self, other: &Self) -> bool {
        self.values == other.values
    }
}

impl KnobValues {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of `name`, if set.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&KnobValue> {
        self.saw(name);
        self.values.get(name)
    }

    /// Records a read of `name` when this set is a pass overlay.
    fn saw(&self, name: &str) {
        if let Some(w) = &self.watch
            && let Ok(mut m) = w.lock()
            && let Some(read) = m.get_mut(name)
        {
            *read = true;
        }
    }

    /// A copy with each of `defaults` set unless the name is given (by the flow, the step or
    /// `--set`), which wins. A default is the lowest layer: it is not marked as given and is not
    /// watched, so a pass that does not read it raises nothing.
    #[must_use]
    pub fn with_defaults(&self, defaults: &[(String, KnobValue)]) -> KnobValues {
        let mut out = self.clone();
        for (name, v) in defaults {
            if !out.given.contains(name) {
                out.values.insert(name.clone(), v.clone());
            }
        }
        out
    }

    /// A copy with each of `options` set and marked as given, which records whether the pass
    /// that holds the copy read it ([`KnobValues::unread`]). The option of a pass in a pipeline
    /// takes this form: it wins over the step and flow values for that pass only.
    #[must_use]
    pub fn with_options(&self, options: &[(String, KnobValue)]) -> KnobValues {
        let mut out = self.clone();
        let mut seen = BTreeMap::new();
        for (name, v) in options {
            out.values.insert(name.clone(), v.clone());
            out.given.insert(name.clone());
            seen.insert(name.clone(), false);
        }
        out.watch = Some(Arc::new(Mutex::new(seen)));
        out
    }

    /// The options of [`KnobValues::with_options`] that nothing read, in name order, through
    /// this set or a copy of it.
    #[must_use]
    pub fn unread(&self) -> Vec<String> {
        self.watch
            .as_ref()
            .and_then(|w| w.lock().ok())
            .map(|m| {
                m.iter()
                    .filter(|(_, read)| !**read)
                    .map(|(n, _)| n.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Sets `name` to `v`.
    pub fn insert(&mut self, name: String, v: KnobValue) {
        self.values.insert(name, v);
    }

    /// Records that `name` was given a value (by a flow table, a step table or `--set`), even
    /// one equal to its default.
    pub fn mark_given(&mut self, name: &str) {
        self.given.insert(name.to_owned());
    }

    /// True if `name` was given a value, not only left at its default.
    #[must_use]
    pub fn is_given(&self, name: &str) -> bool {
        self.saw(name);
        self.given.contains(name)
    }

    /// All values in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &KnobValue)> {
        self.values.iter()
    }
}

/// A typed set of knobs. The `knobs!` macro declares one.
pub trait Knobs: Sized {
    /// The definitions of all knobs of this set.
    fn defs() -> Vec<KnobDef>;

    /// Reads the typed set from resolved values.
    ///
    /// # Errors
    /// Returns `API0003` if a value is missing or has the wrong type.
    fn from_values(v: &KnobValues) -> Result<Self, Diagnostic>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_and_type_serialise_in_snake_case() {
        assert_eq!(
            serde_json::to_string(&KnobClass::NonSemantic).unwrap(),
            "\"non_semantic\""
        );
        assert_eq!(
            serde_json::to_string(&KnobClass::OptOut).unwrap(),
            "\"opt_out\""
        );
        assert_eq!(serde_json::to_string(&KnobType::Bool).unwrap(), "\"bool\"");
    }

    #[test]
    fn knob_def_json_bytes_do_not_depend_on_key_order() {
        let d = def(KnobType::Bool, KnobValue::Bool(true));
        let v = serde_json::to_value(&d).unwrap();
        let serde_json::Value::Object(m) = &v else {
            panic!("not an object");
        };
        let reversed: serde_json::Map<_, _> = m
            .iter()
            .rev()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let reversed = serde_json::Value::Object(reversed);
        assert_ne!(
            serde_json::to_vec(&v).unwrap(),
            serde_json::to_vec(&reversed).unwrap()
        );
        assert_eq!(
            crate::json::canonical_bytes(&v),
            crate::json::canonical_bytes(&reversed)
        );
        let schema = serde_json::to_value(schemars::schema_for!(KnobDef)).unwrap();
        assert_eq!(
            crate::json::canonical_bytes(&schema),
            crate::json::canonical_bytes(&crate::json::sorted(&schema))
        );
    }

    fn def(ty: KnobType, default: KnobValue) -> KnobDef {
        KnobDef {
            name: "test.knob".into(),
            doc: "A test knob.".into(),
            ty,
            default,
            provenance: Provenance::Proposed,
            stability: Stability::Experimental,
            class: KnobClass::Semantic,
        }
    }

    fn code(r: Result<KnobValue, Diagnostic>) -> crate::diag::Code {
        r.unwrap_err().code().clone()
    }

    #[test]
    fn int_check() {
        let d = def(KnobType::Int { min: 0, max: 10 }, KnobValue::Int(1));
        assert_eq!(d.check(&KnobValue::Int(5)).unwrap(), KnobValue::Int(5));
        assert_eq!(code(d.check(&KnobValue::Int(11))), crate::diag::API0004);
        assert_eq!(code(d.check(&KnobValue::Float(1.0))), crate::diag::API0004);
    }

    #[test]
    fn float_check() {
        let d = def(
            KnobType::Float { min: 0.0, max: 1.0 },
            KnobValue::Float(0.5),
        );
        assert_eq!(d.check(&KnobValue::Int(1)).unwrap(), KnobValue::Float(1.0));
        assert_eq!(
            code(d.check(&KnobValue::Float(f64::NAN))),
            crate::diag::API0004
        );
        assert_eq!(code(d.check(&KnobValue::Float(1.5))), crate::diag::API0004);
        assert_eq!(code(d.check(&KnobValue::Int(2))), crate::diag::API0004);
    }

    #[test]
    fn float_check_exact_and_finite() {
        let d = def(
            KnobType::Float {
                min: f64::MIN,
                max: f64::MAX,
            },
            KnobValue::Float(0.0),
        );
        let big = (1_i64 << 53) + 1;
        assert_eq!(code(d.check(&KnobValue::Int(big))), crate::diag::API0004);
        assert!(d.check(&KnobValue::Int(1 << 53)).is_ok());
        let inf = def(
            KnobType::Float {
                min: f64::NEG_INFINITY,
                max: f64::INFINITY,
            },
            KnobValue::Float(0.0),
        );
        assert_eq!(
            code(inf.check(&KnobValue::Float(f64::INFINITY))),
            crate::diag::API0004
        );
        assert_eq!(
            code(inf.check(&KnobValue::Float(f64::NAN))),
            crate::diag::API0004
        );
        let KnobValue::Float(z) = inf.check(&KnobValue::Float(-0.0)).unwrap() else {
            panic!("not a float")
        };
        assert!(z.is_sign_positive());
    }

    #[test]
    fn any_range_prints_as_any() {
        let f = def(
            KnobType::Float {
                min: f64::MIN,
                max: f64::MAX,
            },
            KnobValue::Float(0.0),
        );
        assert_eq!(f.ty.range_text().as_deref(), Some("any"));
        let msg = f.check(&KnobValue::Bool(true)).unwrap_err().message;
        assert!(msg.contains("expects a finite number, got"), "{msg}");
        assert!(msg.len() < 100, "{msg}");
        let i = def(
            KnobType::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
            KnobValue::Int(0),
        );
        assert!(
            i.check(&KnobValue::Bool(true))
                .unwrap_err()
                .message
                .contains("expects an integer, got")
        );
        let r = def(KnobType::Int { min: 1, max: 4 }, KnobValue::Int(1));
        assert_eq!(r.ty.range_text().as_deref(), Some("1 to 4"));
    }

    #[test]
    fn choice_check() {
        let d = def(
            KnobType::Choice {
                values: vec!["fast".into(), "exact".into()],
            },
            KnobValue::Str("fast".into()),
        );
        assert!(d.check(&KnobValue::Str("fast".into())).is_ok());
        let e = d.check(&KnobValue::Str("x".into())).unwrap_err();
        assert_eq!(e.code(), crate::diag::API0004);
        assert!(e.message.contains("fast"));
        assert!(e.message.contains("test.knob"));
    }

    #[test]
    fn map_check() {
        let d = def(
            KnobType::Map {
                values: vec!["deny".into(), "warn".into()],
            },
            KnobValue::Map(BTreeMap::new()),
        );
        let ok = KnobValue::Map([("DB0001".to_owned(), "deny".to_owned())].into());
        let bad = KnobValue::Map([("DB0001".to_owned(), "x".to_owned())].into());
        assert!(d.check(&ok).is_ok());
        assert_eq!(code(d.check(&bad)), crate::diag::API0004);
    }

    #[test]
    fn list_check() {
        let d = def(KnobType::List, KnobValue::List(Vec::new()));
        let ok = KnobValue::List(vec!["b*".to_owned(), "a?".to_owned()]);
        assert_eq!(d.check(&ok).unwrap(), ok, "order is kept");
        assert!(d.check(&KnobValue::List(Vec::new())).is_ok());
        let e = d.check(&KnobValue::Str("a*".into())).unwrap_err();
        assert_eq!(e.code(), crate::diag::API0004);
        assert!(e.message.contains("a list of strings"), "{}", e.message);
        assert!(e.message.contains("test.knob"), "{}", e.message);
        // A table is not a list, and a list is not a table.
        assert_eq!(
            code(d.check(&KnobValue::Map(BTreeMap::new()))),
            crate::diag::API0004
        );
        let m = def(
            KnobType::Map {
                values: vec!["x".into()],
            },
            KnobValue::Map(BTreeMap::new()),
        );
        assert_eq!(code(m.check(&ok)), crate::diag::API0004);
        let e = d.check(&KnobValue::Int(1)).unwrap_err();
        assert!(e.message.contains("integer 1"), "{}", e.message);
        let e = d.check(&KnobValue::Str("a".into())).unwrap_err();
        assert!(e.message.contains("string"), "{}", e.message);
    }

    #[test]
    fn list_describes_its_length() {
        let d = def(KnobType::Bool, KnobValue::Bool(false));
        let e = d
            .check(&KnobValue::List(vec!["a".into(), "b".into()]))
            .unwrap_err();
        assert!(e.message.contains("a list with 2 entries"), "{}", e.message);
    }

    #[test]
    fn bool_rejects_int() {
        let d = def(KnobType::Bool, KnobValue::Bool(false));
        assert!(d.check(&KnobValue::Bool(true)).is_ok());
        assert_eq!(code(d.check(&KnobValue::Int(1))), crate::diag::API0004);
    }

    #[test]
    fn provenance_strings() {
        let cases = [
            (
                Provenance::Literature("Lu et al., TODAES 2015".into()),
                "literature:Lu et al., TODAES 2015",
            ),
            (Provenance::Measured("ispd2005".into()), "measured:ispd2005"),
            (Provenance::Proposed, "proposed"),
        ];
        for (p, s) in cases {
            let json = serde_json::to_value(&p).unwrap();
            assert_eq!(json, serde_json::json!(s));
            assert_eq!(serde_json::from_value::<Provenance>(json).unwrap(), p);
        }
        assert!(serde_json::from_value::<Provenance>(serde_json::json!("guess")).is_err());
    }

    #[test]
    fn knob_value_toml_roundtrip() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct T {
            v: KnobValue,
        }
        let vals = [
            KnobValue::Bool(true),
            KnobValue::Int(-3),
            KnobValue::Float(1.0),
            KnobValue::Float(0.25),
            KnobValue::Str("fast".into()),
            KnobValue::Map([("DB0001".to_owned(), "deny".to_owned())].into()),
            KnobValue::List(vec!["a*".to_owned(), "b?".to_owned()]),
            KnobValue::List(Vec::new()),
        ];
        for v in vals {
            let t = T { v };
            let s = toml::to_string(&t).unwrap();
            assert_eq!(toml::from_str::<T>(&s).unwrap(), t, "{s}");
        }
    }

    #[test]
    fn class_semantics_and_values() {
        assert!(KnobClass::Semantic.is_semantic());
        assert!(KnobClass::OptOut.is_semantic());
        assert!(!KnobClass::NonSemantic.is_semantic());
        let mut v = KnobValues::new();
        v.insert("a.b".into(), KnobValue::Int(1));
        assert_eq!(v.get("a.b"), Some(&KnobValue::Int(1)));
        assert_eq!(v.get("x.y"), None);
        assert_eq!(v.iter().count(), 1);
    }
}
