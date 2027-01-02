//! A value with its place in the file, and the ways to take it as what the format says it is. What is
//! wrong is noted with its place, and the reader goes on, so that it finds all of it.

use std::cell::{Cell, RefCell};

use crate::content::Named;
use crate::fault::{Code, Fault, RCM0104, RCM0105, RCM0106, Severity};
use crate::json::{Json, Limits};
use crate::words::Word;

/// The most that is noted of one file.
pub(crate) const MOST: usize = 1000;

/// What was found so far.
pub(crate) struct Notes {
    pub(crate) limits: Limits,
    /// The terms of records that may still come, see [`Limits::terms`].
    pub(crate) terms: Cell<usize>,
    faults: RefCell<Vec<Fault>>,
}

impl Notes {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            limits,
            terms: Cell::new(limits.terms),
            faults: RefCell::default(),
        }
    }

    /// Notes it, unless there are [`MOST`] already: a file that is wrong all over needs no longer list.
    pub(crate) fn add(&self, code: Code, place: &str, text: impl Into<String>) {
        let mut all = self.faults.borrow_mut();
        // An error is never lost behind warnings.
        let errors = code.severity == Severity::Error
            && all.iter().all(|f| f.code.severity != Severity::Error);
        if all.len() < MOST || errors {
            all.push(Fault::new(code, place, text));
        }
    }

    /// Takes all out.
    pub(crate) fn take(&self) -> Vec<Fault> {
        self.faults.take()
    }
}

/// A value and its place.
pub(crate) struct At<'a> {
    pub(crate) notes: &'a Notes,
    pub(crate) place: String,
    pub(crate) value: &'a Json,
}

impl<'a> At<'a> {
    pub(crate) fn wrong(&self, text: impl Into<String>) {
        self.notes.add(RCM0106, &self.place, text);
    }

    fn not<T>(&self, what: &str) -> Option<T> {
        self.wrong(format!("this is not {what}"));
        None
    }

    fn inside(&self, name: &str) -> String {
        if self.place.is_empty() {
            name.to_owned()
        } else {
            format!("{}.{name}", self.place)
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self.value {
            Json::Number(x) => Some(*x),
            _ => self.not("a number"),
        }
    }

    /// A number that is no less than `least`.
    pub(crate) fn least(&self, least: f64) -> Option<f64> {
        let x = self.number()?;
        if x < least {
            self.wrong(format!("{x} is below {least}"));
            return None;
        }
        Some(x)
    }

    /// A number above zero.
    pub(crate) fn positive(&self) -> Option<f64> {
        let x = self.number()?;
        if x <= 0.0 {
            self.wrong(format!("{x} is not above 0"));
            return None;
        }
        Some(x)
    }

    /// A whole number that is not below zero.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked just before"
    )]
    pub(crate) fn count(&self) -> Option<u32> {
        let x = self.number()?;
        if x < 0.0 || x > f64::from(u32::MAX) || x.fract() != 0.0 {
            return self.not("a whole number");
        }
        Some(x as u32)
    }

    pub(crate) fn text(&self) -> Option<&'a str> {
        match self.value {
            Json::Text(s) => Some(s),
            _ => self.not("a text"),
        }
    }

    pub(crate) fn owned(&self) -> Option<String> {
        self.text().map(ToOwned::to_owned)
    }

    pub(crate) fn truth(&self) -> Option<bool> {
        match self.value {
            Json::Bool(b) => Some(*b),
            _ => self.not("`true` or `false`"),
        }
    }

    pub(crate) fn word<T: Word>(&self) -> Option<T> {
        let word = self.text()?;
        if let Some(v) = T::of(word) {
            return Some(v);
        }
        let all: Vec<_> = T::ALL.iter().map(|(w, _)| format!("`{w}`")).collect();
        self.not(&format!("one of {}", all.join(", ")))
    }

    /// The value, or `None` for `null`.
    #[expect(
        clippy::option_option,
        reason = "the outer one is whether the value is right, the inner one whether there is one"
    )]
    pub(crate) fn or_null<T>(&self, of: impl Fn(&Self) -> Option<T>) -> Option<Option<T>> {
        match self.value {
            Json::Null => Some(None),
            _ => of(self).map(Some),
        }
    }

    /// The entries of a list. All of them are looked at, also behind one that is wrong.
    pub(crate) fn list<T>(&self, of: impl Fn(&At) -> Option<T>) -> Option<Vec<T>> {
        let one = |i: usize, value: &Json| {
            of(&At {
                notes: self.notes,
                place: format!("{}[{i}]", self.place),
                value,
            })
        };
        let all: Vec<Option<T>> = match self.value {
            Json::List(l) => l.iter().enumerate().map(|(i, v)| one(i, v)).collect(),
            Json::Numbers(n) => {
                let each = n.values.iter().enumerate();
                let value = |x: &Option<f64>| x.map_or(Json::Null, Json::Number);
                each.map(|(i, x)| one(i, &value(x))).collect()
            }
            _ => return self.not("a list"),
        };
        all.into_iter().collect()
    }

    /// A list of a fixed length.
    pub(crate) fn exactly<T, const N: usize>(
        &self,
        of: impl Fn(&At) -> Option<T>,
    ) -> Option<[T; N]> {
        let all = self.list(of)?;
        all.try_into().ok().or_else(|| {
            self.wrong(format!("this has not {N} entries"));
            None
        })
    }

    /// A list of numbers, where `null` is allowed.
    pub(crate) fn values(&self) -> Option<Vec<Option<f64>>> {
        match self.value {
            Json::Numbers(n) => Some(n.values.clone()),
            Json::List(l) if l.is_empty() => Some(Vec::new()),
            _ => self.not("a list of numbers"),
        }
    }

    /// A list of numbers.
    pub(crate) fn numbers(&self) -> Option<Vec<f64>> {
        let all: Option<Vec<f64>> = self.values()?.into_iter().collect();
        all.or_else(|| self.not("a list of numbers without `null`"))
    }

    pub(crate) fn object(&self) -> Option<Object<'a>> {
        let Json::Map(map) = self.value else {
            return self.not("an object");
        };
        Some(Object {
            notes: self.notes,
            place: self.place.clone(),
            map,
            known: RefCell::default(),
        })
    }

    /// An object whose keys are names.
    pub(crate) fn named<T>(&self, of: impl Fn(&At) -> Option<T>) -> Option<Named<T>> {
        let Json::Map(map) = self.value else {
            return self.not("an object");
        };
        let one = |(name, value): &(String, Json)| {
            if name.chars().any(char::is_control) {
                self.wrong("a name has a control character");
                return None;
            }
            let v = of(&At {
                notes: self.notes,
                place: self.inside(name),
                value,
            });
            v.map(|v| (name.clone(), v))
        };
        let all: Vec<_> = map.iter().map(one).collect();
        all.into_iter().collect()
    }
}

/// An object with the keys of the format.
pub(crate) struct Object<'a> {
    pub(crate) notes: &'a Notes,
    pub(crate) place: String,
    map: &'a [(String, Json)],
    known: RefCell<Vec<&'static str>>,
}

impl<'a> Object<'a> {
    /// A key that may be missing.
    pub(crate) fn may(&self, key: &'static str) -> Option<At<'a>> {
        self.known.borrow_mut().push(key);
        let value = crate::content::find(self.map, key)?;
        let place = if self.place.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.place)
        };
        Some(At {
            notes: self.notes,
            place,
            value,
        })
    }

    /// A key that has to be there.
    pub(crate) fn need(&self, key: &'static str) -> Option<At<'a>> {
        let found = self.may(key);
        if found.is_none() {
            let text = format!("`{key}` is missing");
            self.notes.add(RCM0105, &self.place, text);
        }
        found
    }

    /// A key that may be missing: `None` when it is there and wrong.
    #[expect(
        clippy::option_option,
        reason = "the outer one is whether the value is right, the inner one whether there is one"
    )]
    pub(crate) fn maybe<T>(
        &self,
        key: &'static str,
        of: impl Fn(&At) -> Option<T>,
    ) -> Option<Option<T>> {
        match self.may(key) {
            None => Some(None),
            Some(at) => of(&at).map(Some),
        }
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        crate::content::find(self.map, key).is_some()
    }

    pub(crate) fn wrong(&self, text: impl Into<String>) {
        self.notes.add(RCM0106, &self.place, text);
    }

    /// Notes all keys that nobody asked for. To be called behind the last key.
    pub(crate) fn done(&self) {
        let known = self.known.borrow();
        for (key, _) in self.map {
            if !known.contains(&key.as_str()) {
                let text = format!("`{key}` is not a key of the format here");
                self.notes.add(RCM0104, &self.place, text);
            }
        }
    }
}

// The same as functions, which fit where one for every lifetime is asked for.

pub(crate) fn number(v: &At) -> Option<f64> {
    v.number()
}

pub(crate) fn positive(v: &At) -> Option<f64> {
    v.positive()
}

pub(crate) fn count(v: &At) -> Option<u32> {
    v.count()
}

pub(crate) fn owned(v: &At) -> Option<String> {
    v.owned()
}

pub(crate) fn truth(v: &At) -> Option<bool> {
    v.truth()
}

pub(crate) fn word<T: Word>(v: &At) -> Option<T> {
    v.word()
}

pub(crate) fn values(v: &At) -> Option<Vec<Option<f64>>> {
    v.values()
}

pub(crate) fn numbers(v: &At) -> Option<Vec<f64>> {
    v.numbers()
}
