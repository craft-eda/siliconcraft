//! Identity of the standard-library layout the layout bounds of `accounting` are audited for.

pub(crate) fn supported_compiler(version: &str, target: &str) -> bool {
    version
        .lines()
        .any(|line| line == "commit-hash: b940084d7eb6a299eb4bfeb8e34901bc051e7ac4")
        && matches!(
            target,
            "aarch64-apple-darwin" | "aarch64-unknown-linux-gnu" | "x86_64-unknown-linux-gnu"
        )
}
