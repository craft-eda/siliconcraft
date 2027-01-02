#![no_main]

use craft_rcmodel::rule::Rule;
use craft_rcmodel::{Kit, Limits};

// Any bytes are a file or faults. A file is written and read as the same text, and each corner is made ready
// for questions or refused.
libfuzzer_sys::fuzz_target!(|d: &[u8]| {
    let Ok(kit) = Kit::read(d, &Limits::default()) else {
        return;
    };
    let text = kit.write();
    let again = Kit::read(text.as_bytes(), &Limits::default());
    assert!(again.is_ok_and(|k| k.write() == text), "{text}");
    for (name, _) in &kit.content().corners {
        let _ = Rule::new(&kit, Some(name));
    }
});
