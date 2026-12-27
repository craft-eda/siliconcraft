//! Sources that need more stack than the thread of the caller has.

use sc_downto::{Options, Source, elaborate, exchange};
use std::fmt::Write as _;

/// The stack that the standard library gives a thread.
const CALLER_STACK_BYTES: usize = 2 << 20;

/// `count` packages, each with an instance of the next one in its body, and an entity that reads
/// a constant through all of them. `downto` recurses over the chain.
fn chain(count: usize) -> String {
    let mut text = String::new();
    for i in 0..count {
        let (instance, value) = if i + 1 < count {
            let next = i + 1;
            (
                format!("package q is new work.g{next} generic map (w => w + 1);"),
                "q.k",
            )
        } else {
            (String::new(), "w")
        };
        let _ = writeln!(
            text,
            "package g{i} is generic (w : natural); constant k : natural; end;
             package body g{i} is {instance} constant k : natural := {value}; end;"
        );
    }
    text + "entity top is end;
            architecture rtl of top is
              package i is new work.g0 generic map (w => 1);
              constant c : natural := i.k;
            begin end;"
}

/// Runs `check` on the source of a chain that overflows the stack of its thread when the
/// frontend runs on it, which ends the process.
fn on_a_small_stack(check: impl FnOnce(&[Source<'_>]) + Send + 'static) {
    let thread = std::thread::Builder::new()
        .stack_size(CALLER_STACK_BYTES)
        .spawn(move || {
            let text = chain(1000);
            check(&[Source {
                library: "work",
                path: "top.vhd",
                text: &text,
            }]);
        })
        .map(std::thread::JoinHandle::join);
    assert!(matches!(thread, Ok(Ok(()))), "{thread:?}");
}

#[test]
fn elaborate_does_not_need_the_stack_of_the_caller() {
    on_a_small_stack(|sources| {
        let top = elaborate(sources, "work", "top", Options::default()).unwrap();
        assert_eq!((&*top.entity, &*top.architecture), ("top", "rtl"));
        assert_eq!(top.findings, []);
    });
}

#[test]
fn exchange_does_not_need_the_stack_of_the_caller() {
    on_a_small_stack(|sources| {
        let exchange = exchange(sources, "work", "top", Options::default()).unwrap();
        assert_eq!(exchange.modules.len(), 1);
    });
}
