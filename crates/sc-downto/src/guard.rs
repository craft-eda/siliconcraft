//! Keeps a fault of the linked frontend away from the process of the caller.

use crate::Failure;

/// The stack of the frontend thread, the size that `sc-equiv-rtl` gives its reader of nested
/// input. It holds [`MAX_NESTING`] levels of declarations; the 2 MiB of a thread of the standard
/// library hold 512. The system commits the pages that are used only.
const STACK_BYTES: usize = 256 << 20;

/// How deep types and package instances may nest. `downto` recurses once for each level and needs
/// 2 MiB for 512 levels, so this many need a sixteenth of [`STACK_BYTES`].
pub(crate) const MAX_NESTING: u32 = 1 << 12;

/// Runs `work` on a thread of its own with a stack of [`STACK_BYTES`] and waits for it. A panic
/// in it is a [`Failure::Internal`] with the text of the panic. An overflow of the stack is no
/// panic: it ends the process, and only the size of the stack guards against it.
#[allow(
    clippy::disallowed_methods,
    reason = "one thread, joined before the return, so the result does not depend on scheduling; \
              it is scoped to borrow the sources"
)]
pub(crate) fn run<T: Send>(work: impl FnOnce() -> Result<T, Failure> + Send) -> Result<T, Failure> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("sc-downto".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .map_err(|e| {
                Failure::Internal(format!("cannot start the thread of the VHDL frontend: {e}"))
            })?;
        thread.join().unwrap_or_else(|payload| {
            let text = sc_core::panic::text(&*payload).unwrap_or("a panic without a message");
            Err(Failure::Internal(format!(
                "internal error in the VHDL frontend: {text}"
            )))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::run;
    use crate::Failure;

    #[test]
    fn a_panic_is_a_failure_with_its_text_and_the_next_call_works() {
        let units = [3];
        let index = std::hint::black_box(1);
        let result = run(|| Ok(units[index]));
        assert_eq!(
            result,
            Err(Failure::Internal(
                "internal error in the VHDL frontend: index out of bounds: the len is 1 but the \
                 index is 1"
                    .to_owned()
            ))
        );
        assert_eq!(run(|| Ok(units[0])), Ok(3));
    }

    #[test]
    fn a_panic_without_a_message_is_a_failure() {
        let result: Result<(), _> = run(|| std::panic::panic_any(7_u32));
        assert_eq!(
            result,
            Err(Failure::Internal(
                "internal error in the VHDL frontend: a panic without a message".to_owned()
            ))
        );
    }

    #[test]
    fn a_failure_of_the_work_is_kept() {
        let failure = Failure::Request("no such entity".to_owned());
        let result: Result<(), _> = run(|| Err(failure.clone()));
        assert_eq!(result, Err(failure));
    }
}
