//! Files that are broken in any way: the reader and the rule say so and never panic.

use craft_rcmodel::rule::{
    Around, At, Beside, First, Prepared, Rect, Rule, Scratch, Second, Shape, Stop, Third, Wire,
};
use craft_rcmodel::{Kit, Limits, Severity};
use proptest::prelude::*;
use serde_json::{Value, json};

const MADE_UP: &str = include_str!("../data/made-up.json");

/// Reads a file, writes it again, and asks every layer of every corner.
fn use_all_of(bytes: &[u8]) {
    let kit = match Kit::read(bytes, &Limits::default()) {
        Ok(k) => k,
        Err(faults) => {
            assert!(faults.iter().any(|f| f.code.severity == Severity::Error));
            return;
        }
    };
    let text = kit.write();
    let again = Kit::read(text.as_bytes(), &Limits::default()).unwrap();
    // Records that were left out are not there to be noted again.
    assert_eq!(again.content(), kit.content());
    assert_eq!(again.write(), text);
    for (corner, _) in &kit.content().corners {
        let Ok(rule) = Rule::new(&kit, Some(corner)) else {
            continue;
        };
        let layers: Vec<_> = rule.layers().map(|(id, _)| id).collect();
        for layer in layers {
            ask(&rule, layer);
        }
    }
}

fn ask(rule: &Rule, layer: craft_rcmodel::rule::LayerId) {
    let beside = |spacing| {
        Some(Beside {
            spacing,
            width: 0.2,
            mask: Some(2),
        })
    };
    let w = Wire {
        layer,
        width: 0.2,
        mask: Some(1),
        sides: [beside(0.2), beside(0.5)],
    };
    let stop = Stop {
        at: At::End,
        width: 0.2,
        run: 1.0,
        ahead: None,
        metal: &[Shape {
            across: [-0.1, 0.3],
            along: [1.2, 1.5],
            mask: Some(2),
        }],
        stops: [true, false],
    };
    let _ = rule.longer(layer, Some(1), &stop);
    let _ = rule.ohm_per_um(&w, 50.0, Some(0.5));
    let _ = rule.furthest_neighbour(layer);
    let mut p = Prepared::default();
    if rule.prepare(&w, &mut p).is_err() {
        return;
    }
    let wires = |next: Option<_>| {
        next.map_or(First::Nothing, |layer| First::Wires {
            width: 0.2,
            spacing: 0.4,
            masks: [Some(1), Some(2)],
            layer,
        })
    };
    let metal = [Rect {
        across: [-0.2, 0.3],
        along: [0.1, 0.5],
    }];
    let around = Around {
        first: rule.next(layer).map(wires),
        second: [Second::Metal(&metal), Second::Share(1.0)],
        third: [Third::NoLayer; 2],
    };
    let mut scratch = Scratch::default();
    if let Ok(found) = rule.per_um(&mut p, &around, 1.0, &mut scratch) {
        assert!(!found.total().is_nan());
    }
    let placed = [[0.1, 0.2], [0.7, 0.8], [1.1, 1.3]].map(|along| Shape {
        across: [-3.0, 0.2],
        along,
        mask: Some(1),
    });
    let around = Around {
        first: [First::Metal(&placed); 2],
        ..around
    };
    let found = rule.per_um(&mut p, &around, 1.0, &mut scratch);
    if let Ok(found) = found.and_then(|_| rule.end(&mut p, Some(1), &stop, &mut scratch)) {
        assert!(!found.total().is_nan());
    }
}

/// The place of a node, by turns into its entries.
fn node<'a>(mut v: &'a mut Value, turns: &[usize]) -> &'a mut Value {
    for t in turns {
        let count = match v {
            Value::Array(a) => a.len(),
            Value::Object(o) => o.len(),
            _ => 0,
        };
        if count == 0 {
            break;
        }
        v = match v {
            Value::Array(a) => &mut a[t % count],
            Value::Object(o) => o.values_mut().nth(t % count).unwrap(),
            _ => unreachable!(),
        };
    }
    v
}

fn others() -> Vec<Value> {
    vec![
        Value::Null,
        json!(0),
        json!(-1),
        json!(1e300),
        json!(5e-324),
        json!(0.1),
        json!("all"),
        json!("m3"),
        json!([]),
        json!({}),
        json!([0, 1]),
        json!({"um": 1}),
        json!([[1, 2], [3, 4]]),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]

    /// One node of the tree is another value, or is gone.
    #[test]
    fn another_value_anywhere(turns in prop::collection::vec(0_usize..1000, 1..10), to in 0_usize..14) {
        let mut all: Value = serde_json::from_str(MADE_UP).unwrap();
        let place = node(&mut all, &turns);
        match others().get(to) {
            Some(v) => *place = v.clone(),
            None => match place {
                Value::Array(a) => { a.pop(); }
                Value::Object(o) => { let key = o.keys().next().cloned(); key.map(|k| o.shift_remove(&k)); }
                other => *other = Value::Null,
            },
        }
        use_all_of(all.to_string().as_bytes());
    }

    /// Some bytes are others, or the file ends early.
    #[test]
    fn other_bytes(at in 0_usize..MADE_UP.len(), byte in any::<u8>(), end in any::<bool>()) {
        let mut all = MADE_UP.as_bytes().to_vec();
        if end {
            all.truncate(at);
        }
        if let Some(b) = all.get_mut(at) {
            *b = byte;
        }
        use_all_of(&all);
    }
}

/// Objects within each other are refused long before the stack ends.
#[test]
fn deep_files_are_refused() {
    for (open, count) in [("[", 1_000_000), ("{\"a\":", 1_000_000)] {
        let faults = Kit::read(open.repeat(count).as_bytes(), &Limits::default()).unwrap_err();
        assert_eq!(faults[0].code, craft_rcmodel::RCM0102);
    }
}
