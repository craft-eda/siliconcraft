//! The text of a caught panic.

use std::any::Any;

/// The message of a panic from its payload, as `catch_unwind` or the join of a thread gives it.
/// `None` when the payload is not a string, which `panic!` never makes.
///
/// Pass `&*payload` for a boxed payload: `&payload` is the box and not what it holds.
#[must_use]
pub fn text(payload: &(dyn Any + Send)) -> Option<&str> {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
}

#[cfg(test)]
mod tests {
    use super::text;
    use std::panic::{catch_unwind, panic_any};

    #[test]
    fn a_message_is_read_with_and_without_arguments() {
        let fixed = catch_unwind(|| panic!("boom")).unwrap_err();
        assert_eq!(text(&*fixed), Some("boom"));
        let n = std::hint::black_box(7);
        let formatted = catch_unwind(|| panic!("boom {n}")).unwrap_err();
        assert_eq!(text(&*formatted), Some("boom 7"));
    }

    #[test]
    fn a_payload_that_is_no_string_has_no_text() {
        let other = catch_unwind(|| panic_any(7_u32)).unwrap_err();
        assert_eq!(text(&*other), None);
    }
}
