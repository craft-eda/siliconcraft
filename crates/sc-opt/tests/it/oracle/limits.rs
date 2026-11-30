//! The rows of `bench/reference/opt-oracle.toml`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::OnceLock;

use serde::Deserialize;

/// One case: today's value, the best known and where the best comes from.
#[derive(Deserialize, Debug)]
pub struct Row {
    pub name: String,
    pub today: f64,
    pub best: f64,
    pub source: String,
}

#[derive(Deserialize)]
struct File {
    case: Vec<Row>,
}

fn rows() -> &'static [Row] {
    static R: OnceLock<Vec<Row>> = OnceLock::new();
    R.get_or_init(|| {
        let text = include_str!("../../../../../bench/reference/opt-oracle.toml");
        toml::from_str::<File>(text).unwrap().case
    })
}

/// The tolerance of a value written with three decimals.
const EPS: f64 = 2.0e-3;

/// Which way a value improves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code, reason = "used by later groups")]
pub enum Dir {
    /// A larger value is better (a required time, a slack).
    Higher,
    /// A smaller value is better (a cost, a delay, a count).
    Lower,
}

/// Grades one case: `today` and `best` are what the run measured. Both must equal the row (to the
/// decimals written), and `today` must not be better than `best` (that would be a weak oracle).
/// The failure message is the row to write.
pub fn grade(name: &str, today: f64, best: f64, source: &str, dir: Dir) {
    let line = format!(
        "[[case]]\nname = \"{name}\"\ntoday = {today:.3}\nbest = {best:.3}\nsource = \"{source}\""
    );
    if std::env::var_os("OPT_ORACLE_PRINT").is_some() {
        eprintln!("{line}\n");
        return;
    }
    let Some(row) = rows().iter().find(|r| r.name == name) else {
        panic!("no row for the case; write\n{line}");
    };
    assert_eq!(row.source, source, "{name}: source");
    assert!(
        (row.best - best).abs() < EPS,
        "{name}: best known {best:.3} is not the row's {:.3}\n{line}",
        row.best
    );
    assert!(
        (row.today - today).abs() < EPS,
        "{name}: today's value {today:.3} is not the row's {:.3}\n{line}",
        row.today
    );
    let beyond = match dir {
        Dir::Higher => today > best + EPS,
        Dir::Lower => today < best - EPS,
    };
    assert!(
        !beyond,
        "{name}: today {today:.3} is better than the best known {best:.3}"
    );
}
