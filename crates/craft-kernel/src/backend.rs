//! Backend selection.

use craft_api::command::Stability;
use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobClass, KnobDef, KnobType, KnobValue, Provenance};

use crate::codes::{BACKEND, NO_FALLBACK};

/// A backend a kernel can run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backend {
    /// The Rust implementation on the CPU.
    Cpu,
}

impl Backend {
    /// The name used in the `kernel.backend.<kernel>` knob.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Cpu => "cpu",
        }
    }
}

/// The knob that picks the backend of `kernel`: `kernel.backend.<kernel>`.
#[must_use]
pub fn backend_knob(kernel: &str) -> KnobDef {
    KnobDef {
        name: format!("kernel.backend.{kernel}"),
        doc: format!("The backend the `{kernel}` kernel runs on."),
        ty: KnobType::Choice {
            values: ["cpu", "cxx", "gpu", "tt"].map(String::from).to_vec(),
        },
        default: KnobValue::Str("cpu".into()),
        provenance: Provenance::Proposed,
        stability: Stability::Experimental,
        class: KnobClass::Semantic,
    }
}

/// The knob that lets `kernel` give up determinism: `kernel.nondeterministic.<kernel>`.
#[must_use]
#[doc(hidden)]
pub fn opt_out_knob(kernel: &str) -> KnobDef {
    KnobDef {
        name: format!("kernel.nondeterministic.{kernel}"),
        doc: format!("Lets the `{kernel}` kernel give up the determinism guarantee."),
        ty: KnobType::Bool,
        default: KnobValue::Bool(false),
        provenance: Provenance::Proposed,
        stability: Stability::Experimental,
        class: KnobClass::OptOut,
    }
}

/// Picks the backend for `kernel`.
///
/// Returns the requested backend if it is in `available`. Otherwise it falls back to
/// the CPU with a `KRN0001` warning, or fails with `KRN0008` in hermetic mode.
///
/// # Errors
///
/// `KRN0008` when the requested backend is not available and `hermetic` is set, or
/// when neither the requested backend nor the CPU is available.
pub fn select_backend(
    kernel: &str,
    requested: &str,
    available: &[Backend],
    hermetic: bool,
) -> Result<(Backend, Option<Diagnostic>), Diagnostic> {
    if let Some(b) = available.iter().find(|b| b.as_str() == requested) {
        return Ok((*b, None));
    }
    let msg = format!("backend `{requested}` is not available for kernel `{kernel}`");
    if hermetic {
        return Err(Diagnostic::new(
            NO_FALLBACK,
            format!("{msg}, and `--hermetic` forbids a fallback"),
        ));
    }
    if available.contains(&Backend::Cpu) {
        Ok((
            Backend::Cpu,
            Some(Diagnostic::new(
                BACKEND,
                format!("{msg}; using `cpu` instead"),
            )),
        ))
    } else {
        Err(Diagnostic::new(
            NO_FALLBACK,
            format!("{msg}, and the kernel has no `cpu` backend to fall back to"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::Severity;

    #[test]
    fn select_available() {
        let (b, d) = select_backend("k", "cpu", &[Backend::Cpu], false).unwrap();
        assert_eq!(b, Backend::Cpu);
        assert!(d.is_none());
    }

    #[test]
    fn select_fallback_warns() {
        let (b, d) = select_backend("k", "gpu", &[Backend::Cpu], false).unwrap();
        assert_eq!(b, Backend::Cpu);
        let d = d.unwrap();
        assert_eq!(d.code(), BACKEND);
        assert_eq!(d.severity(), Severity::Warning);
    }

    #[test]
    fn select_hermetic_errors() {
        let e = select_backend("k", "gpu", &[Backend::Cpu], true).unwrap_err();
        assert_eq!(e.code(), NO_FALLBACK);
        assert_eq!(e.severity(), Severity::Error);
    }

    #[test]
    fn select_no_cpu_errors() {
        let e = select_backend("k", "gpu", &[], false).unwrap_err();
        assert_eq!(e.code(), NO_FALLBACK);
        assert_eq!(e.severity(), Severity::Error);
        assert!(e.message.contains("cpu"));
    }

    #[test]
    fn knob_defs_are_valid() {
        let b = backend_knob("demo");
        assert_eq!(b.name, "kernel.backend.demo");
        assert!(b.check(&b.default).is_ok());
        let o = opt_out_knob("demo");
        assert_eq!(o.name, "kernel.nondeterministic.demo");
        assert!(o.check(&o.default).is_ok());
    }
}
