//! The wires of the Word IR in the model: the attach list becomes `Model.wires`, a load is no
//! connection of its instance, and the flat wires of the model are the flat wires of the Word
//! IR (`WordIr::flat_wires`, the reference of this check).
#![allow(clippy::unwrap_used, reason = "tests")]

use sc_equiv_model::wires::{Leaf, LeafRole, flat_wires};
use sc_equiv_word::{read_text, to_model};

const TEXT: &str = "sc.word 1
library \"PAD\" {
  %0 = input \"oe\" : i1
  %1 = output \"q\" %0 : i1
  inout \"pad\" : i4
}
library \"DRV\" {
  %0 = input \"en\" : i1
  %1 = output \"o\" %0 : i4
}
library \"ADC\" {
  %0 = input \"ai\" : i4
  %1 = output \"q\" %0 : i1
}
module \"ring\" {
  %0 = input \"oe\" : i1
  %1 = inst \"PAD\" \"u_pad\" (%0) : i1
  %2 = inst \"DRV\" \"u_drv\" (%0) : i4
  %3 = dontcare : i4
  %4 = inst \"ADC\" \"u_adc\" (%3) : i1
  output \"q\" %1
  inout \"io\" : i4
  attach \"io\" port \"io\" 0..4, pin \"u_pad\" \"pad\" 0..4, drive \"u_drv\" \"o\" 0..4, load \"u_adc\" \"ai\" 0..4
}
module \"top\" {
  %0 = input \"oe\" : i1
  %1 = inst \"ring\" \"u_ring\" (%0) : i1
  output \"q\" %1
  inout \"p\" : i4
  attach \"p\" port \"p\" 0..4, pin \"u_ring\" \"io\" 0..4
}
";

fn text_of(l: &Leaf) -> String {
    let at = if l.path.is_empty() {
        String::new()
    } else {
        format!("{}.", l.path.join("."))
    };
    format!("{at}{}[{}]", l.pin, l.bit)
}

#[test]
fn the_model_wires_are_the_flat_wires_of_the_word_ir() {
    let ir = read_text(TEXT, "t.wir").unwrap().0;
    let v = to_model(&ir, "top").unwrap();
    let flat = flat_wires(v.model()).unwrap();
    let ours: Vec<Vec<String>> = flat
        .iter()
        .map(|w| {
            let mut s: Vec<String> = w.iter().map(text_of).collect();
            s.sort();
            s
        })
        .collect();
    let top = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "top")
        .unwrap();
    let mut reference: Vec<Vec<String>> = ir
        .flat_wires(top)
        .into_iter()
        .map(|mut w| {
            w.sort();
            w
        })
        .collect();
    reference.sort();
    let mut ours = ours;
    ours.sort();
    assert_eq!(ours, reference);
    // Four wires (one for each bit), each with the port, the pin, the driver and the load.
    assert_eq!(flat.len(), 4);
    for w in &flat {
        let roles: Vec<LeafRole> = w.iter().map(|l| l.role).collect();
        assert_eq!(roles.len(), 4, "{w:?}");
        for r in [
            LeafRole::Top,
            LeafRole::Pin,
            LeafRole::Drive,
            LeafRole::Load,
        ] {
            assert!(roles.contains(&r), "{r:?} missing in {w:?}");
        }
    }
}

#[test]
fn a_load_is_no_connection_of_the_instance_and_a_driver_is() {
    let ir = read_text(TEXT, "t.wir").unwrap().0;
    let v = to_model(&ir, "top").unwrap();
    let m = v.model();
    let ring = m.modules.iter().find(|x| x.name == "ring").unwrap();
    let conns = |name: &str| -> Vec<String> {
        ring.insts
            .iter()
            .find(|i| i.name == name)
            .unwrap()
            .conns
            .iter()
            .map(|c| c.port.clone())
            .collect()
    };
    assert_eq!(
        conns("u_adc"),
        vec!["q".to_owned()],
        "the load pin `ai` is cut"
    );
    assert_eq!(conns("u_drv"), vec!["en".to_owned(), "o".to_owned()]);
    assert_eq!(conns("u_pad"), vec!["oe".to_owned(), "q".to_owned()]);
}
