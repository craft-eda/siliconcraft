//! The generics of the top entity from the options.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_downto::{Elaborated, Failure, Options, Source, elaborate, exchange, word};
use sc_word::Bits;

use crate::machine::{Machine, to_text};
use crate::word::{HEAD, print};

fn text() -> String {
    format!(
        "{HEAD}
        package p is type colour is (red, green, blue); end;
        {HEAD}
        entity top is
          generic (w : positive := 2; on_bits : std_ulogic_vector(3 downto 0) := \"0000\"; b : boolean := false;
            c : work.p.colour := work.p.red; s : string := \"ab\"; \\Mixed\\ : integer range -4 to 3 := 0);
          port (a : in std_ulogic_vector(w - 1 downto 0); q : out std_ulogic_vector(w - 1 downto 0);
            k : out std_ulogic_vector(3 downto 0); n : out std_ulogic_vector(9 downto 0));
        end;
        architecture rtl of top is begin
          q <= not a when b else a; k <= on_bits;
          n <= std_ulogic_vector(to_unsigned(work.p.colour'pos(c), 2) & to_unsigned(s'length, 4)
                 & to_unsigned(\\Mixed\\ + 4, 4));
        end;"
    )
}

fn run(generics: &[(&str, &str)]) -> Result<Elaborated, Failure> {
    let text = text();
    let source = Source {
        library: "work",
        path: "top.vhd",
        text: &text,
    };
    let owned = |(n, v): &(&str, &str)| ((*n).to_owned(), (*v).to_owned());
    let generics: Vec<_> = generics.iter().map(owned).collect();
    let options = Options {
        generics: &generics,
        ..Options::default()
    };
    let result = word(&[source], "work", "top", options);
    // Every way to elaborate takes them.
    let others = [
        elaborate(&[source], "work", "top", options).err(),
        exchange(&[source], "work", "top", options).err(),
    ];
    if let Err(failure) = &result {
        assert_eq!(others, [Some(failure.clone()), Some(failure.clone())]);
    } else {
        assert_eq!(others, [None, None]);
    }
    result
}

/// The outputs when the input is 0.
fn values(generics: &[(&str, &str)]) -> Vec<String> {
    let found = run(generics).unwrap_or_else(|e| panic!("{generics:?}\n{e:#?}"));
    let mut machine = Machine::new(&found.ir);
    let inputs = machine.inputs().into_iter();
    let inputs: Vec<Bits> = inputs.map(|(_, width)| Bits::zero(width)).collect();
    machine.run(&inputs).iter().map(to_text).collect()
}

#[test]
fn a_generic_of_the_top_has_the_value_of_the_options() {
    assert_eq!(values(&[]), ["00", "0000", "0000100100"]);
    assert_eq!(
        values(&[
            ("W", "5"),
            ("on_bits", "1010"),
            ("B", "true"),
            ("c", "blue"),
            ("s", "x y z"),
            ("\\Mixed\\", "-4"),
        ]),
        ["11111", "1010", "1001010000"]
    );
}

#[test]
fn a_generic_that_does_not_fit_is_an_error() {
    let message = |generics: &[(&str, &str)]| match run(generics) {
        Err(Failure::Request(message)) => message,
        Err(e) => panic!("{e:#?}"),
        Ok(found) => panic!("{}", print(&found.ir)),
    };
    for (generics, want) in [
        (&[("x", "1")][..], "x"),
        (&[("mixed", "1")], "mixed"),
        (&[("w", "red")], "red"),
        (&[("c", "pink")], "pink"),
        (&[("on_bits", "1012")], "1012"),
    ] {
        let message = message(generics);
        assert!(message.contains(want), "{message}");
    }
    assert_eq!(
        message(&[("w", "3"), ("W", "4")]),
        "generic W has two values"
    );
}

/// A value outside the subtype is an error of the design, at the declaration.
#[test]
fn a_generic_outside_its_subtype_is_an_error() {
    for generics in [[("w", "0")], [("on_bits", "101")], [("\\Mixed\\", "4")]] {
        match run(&generics) {
            Err(Failure::Request(_) | Failure::Sources(_)) => {}
            Err(e) => panic!("{e:#?}"),
            Ok(found) => panic!("{generics:?}\n{}", print(&found.ir)),
        }
    }
}
