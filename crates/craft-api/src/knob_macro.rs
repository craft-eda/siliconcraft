//! The `knobs!` macro and the trait that maps field types to knob types.

use std::collections::BTreeMap;

use crate::knob::{KnobType, KnobValue};

/// The range or choice list a knob declares.
#[derive(Debug, Clone, PartialEq)]
pub enum Constraint {
    /// No limit beyond the type.
    Any,
    /// An inclusive range.
    Range(KnobValue, KnobValue),
    /// One of a list of strings.
    OneOf(Vec<String>),
}

/// A Rust type that can be a knob field.
pub trait KnobField: Sized {
    /// The knob type for this field type under `c`. An unsupported pair gives
    /// `Choice` with no values, whose default fails `KnobDef::check`, so the
    /// registry rejects it.
    fn knob_type(c: Constraint) -> KnobType;

    /// The value of `self` as a knob value.
    fn to_value(&self) -> KnobValue;

    /// Reads a field from a knob value, or `None` on a type mismatch.
    fn from_value(v: &KnobValue) -> Option<Self>;
}

fn unsupported() -> KnobType {
    KnobType::Choice { values: Vec::new() }
}

/// `n` as a float, if exact (`|n| <= 2^53`).
fn exact_f64(n: i64) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    (n.unsigned_abs() <= 1 << 53).then_some(n as f64)
}

impl KnobField for bool {
    fn knob_type(c: Constraint) -> KnobType {
        match c {
            Constraint::Any => KnobType::Bool,
            _ => unsupported(),
        }
    }

    fn to_value(&self) -> KnobValue {
        KnobValue::Bool(*self)
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

impl KnobField for i64 {
    fn knob_type(c: Constraint) -> KnobType {
        match c {
            Constraint::Any => KnobType::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
            Constraint::Range(KnobValue::Int(min), KnobValue::Int(max)) => {
                KnobType::Int { min, max }
            }
            _ => unsupported(),
        }
    }

    fn to_value(&self) -> KnobValue {
        KnobValue::Int(*self)
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::Int(i) => Some(*i),
            _ => None,
        }
    }
}

impl KnobField for f64 {
    fn knob_type(c: Constraint) -> KnobType {
        match c {
            // No infinities: JSON cannot hold them.
            Constraint::Any => KnobType::Float {
                min: f64::MIN,
                max: f64::MAX,
            },
            Constraint::Range(KnobValue::Float(min), KnobValue::Float(max)) => {
                KnobType::Float { min, max }
            }
            Constraint::Range(KnobValue::Int(min), KnobValue::Int(max)) => {
                match (exact_f64(min), exact_f64(max)) {
                    (Some(min), Some(max)) => KnobType::Float { min, max },
                    _ => unsupported(),
                }
            }
            _ => unsupported(),
        }
    }

    fn to_value(&self) -> KnobValue {
        KnobValue::Float(*self)
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::Float(f) => Some(*f),
            _ => None,
        }
    }
}

/// An optional float: `None` is [`KnobValue::Unset`], the default of a knob that has no value
/// until the user gives one.
impl KnobField for Option<f64> {
    fn knob_type(c: Constraint) -> KnobType {
        <f64 as KnobField>::knob_type(c)
    }

    fn to_value(&self) -> KnobValue {
        self.map_or(KnobValue::Unset, KnobValue::Float)
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::Unset => Some(None),
            KnobValue::Float(f) => Some(Some(*f)),
            _ => None,
        }
    }
}

impl KnobField for String {
    fn knob_type(c: Constraint) -> KnobType {
        match c {
            Constraint::OneOf(values) => KnobType::Choice { values },
            _ => unsupported(),
        }
    }

    fn to_value(&self) -> KnobValue {
        KnobValue::Str(self.clone())
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::Str(s) => Some(s.clone()),
            _ => None,
        }
    }
}

impl KnobField for BTreeMap<String, String> {
    fn knob_type(c: Constraint) -> KnobType {
        match c {
            Constraint::OneOf(values) => KnobType::Map { values },
            _ => unsupported(),
        }
    }

    fn to_value(&self) -> KnobValue {
        KnobValue::Map(self.clone())
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::Map(m) => Some(m.clone()),
            _ => None,
        }
    }
}

impl KnobField for Vec<String> {
    fn knob_type(c: Constraint) -> KnobType {
        match c {
            Constraint::Any => KnobType::List,
            _ => unsupported(),
        }
    }

    fn to_value(&self) -> KnobValue {
        KnobValue::List(self.clone())
    }

    fn from_value(v: &KnobValue) -> Option<Self> {
        match v {
            KnobValue::List(l) => Some(l.clone()),
            _ => None,
        }
    }
}

/// Joins doc lines into one line.
#[doc(hidden)]
#[must_use]
pub fn join_doc(lines: &[&str]) -> String {
    lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ")
}

/// Declares a typed knob set: a struct, its `Default` and its `Knobs` impl.
///
/// Each field has a type, a default, a constraint (`any`, `range(lo, hi)` or
/// `one_of("a", ...)`), a provenance (`literature("...")`, `measured("...")` or
/// `proposed`), a stability (`stable` or `experimental`) and a class
/// (`semantic`, `non_semantic` or `opt_out`). Knob names are
/// `<prefix>.<field>`.
///
/// ```
/// use craft_api::knob::Knobs;
///
/// craft_api::knobs! {
///     /// Demo knobs.
///     pub struct DemoKnobs in "demo" {
///         /// Worker threads.
///         threads: i64 = 0, range(0, 64), proposed, experimental, non_semantic;
///     }
/// }
///
/// assert_eq!(DemoKnobs::defs()[0].name, "demo.threads");
/// ```
#[macro_export]
macro_rules! knobs {
    (
        $(#[$smeta:meta])*
        $vis:vis struct $name:ident in $prefix:literal {
            $(
                $(#[doc = $fdoc:literal])*
                $field:ident : $ty:ty = $default:expr,
                $cons:ident $( ( $($carg:tt)* ) )?,
                $prov:ident $( ( $($parg:tt)* ) )?,
                $stab:ident,
                $class:ident ;
            )*
        }
    ) => {
        $(#[$smeta])*
        #[derive(Debug, Clone, PartialEq)]
        $vis struct $name {
            $(
                $(#[doc = $fdoc])*
                pub $field: $ty,
            )*
        }

        impl ::core::default::Default for $name {
            fn default() -> Self {
                Self {
                    $( $field: ::core::convert::Into::into($default), )*
                }
            }
        }

        impl $crate::knob::Knobs for $name {
            fn defs() -> ::std::vec::Vec<$crate::knob::KnobDef> {
                let d = <Self as ::core::default::Default>::default();
                ::std::vec![
                    $(
                        $crate::knob::KnobDef {
                            name: ::std::string::String::from(
                                ::core::concat!($prefix, ".", ::core::stringify!($field))
                            ),
                            doc: $crate::knob_macro::join_doc(&[$($fdoc),*]),
                            ty: <$ty as $crate::knob_macro::KnobField>::knob_type(
                                $crate::__knobs_constraint!($cons $($($carg)*)?)
                            ),
                            default: <$ty as $crate::knob_macro::KnobField>::to_value(&d.$field),
                            provenance: $crate::__knobs_provenance!($prov $($($parg)*)?),
                            stability: $crate::__knobs_stability!($stab),
                            class: $crate::__knobs_class!($class),
                        },
                    )*
                ]
            }

            fn from_values(
                v: &$crate::knob::KnobValues,
            ) -> ::core::result::Result<Self, $crate::diag::Diagnostic> {
                ::core::result::Result::Ok(Self {
                    $(
                        $field: {
                            let name = ::core::concat!($prefix, ".", ::core::stringify!($field));
                            let value = v.get(name).ok_or_else(|| {
                                $crate::diag::Diagnostic::new(
                                    $crate::diag::API0003,
                                    ::std::format!("knob `{name}` has no value"),
                                )
                            })?;
                            <$ty as $crate::knob_macro::KnobField>::from_value(value)
                                .ok_or_else(|| {
                                    $crate::diag::Diagnostic::new(
                                        $crate::diag::API0003,
                                        ::std::format!("knob `{name}` has a value of the wrong type"),
                                    )
                                })?
                        },
                    )*
                })
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __knobs_constraint {
    (any) => { $crate::knob_macro::Constraint::Any };
    (range $lo:expr, $hi:expr) => {
        $crate::knob_macro::Constraint::Range(
            $crate::knob::KnobValue::from($lo),
            $crate::knob::KnobValue::from($hi),
        )
    };
    (one_of $($v:literal),+ $(,)?) => {
        $crate::knob_macro::Constraint::OneOf(
            ::std::vec![$(::std::string::String::from($v)),+]
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __knobs_provenance {
    (literature $c:literal) => {
        $crate::knob::Provenance::Literature(::std::string::String::from($c))
    };
    (measured $b:literal) => {
        $crate::knob::Provenance::Measured(::std::string::String::from($b))
    };
    (proposed) => {
        $crate::knob::Provenance::Proposed
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __knobs_stability {
    (stable) => {
        $crate::command::Stability::Stable
    };
    (experimental) => {
        $crate::command::Stability::Experimental
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __knobs_class {
    (semantic) => {
        $crate::knob::KnobClass::Semantic
    };
    (non_semantic) => {
        $crate::knob::KnobClass::NonSemantic
    };
    (opt_out) => {
        $crate::knob::KnobClass::OptOut
    };
}
