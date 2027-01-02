#[path = "src/layout_identity.rs"]
mod layout_identity;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(sc_db_supported_layout)");
    println!("cargo:rerun-if-changed=src/layout_identity.rs");
    println!("cargo:rerun-if-env-changed=RUSTC");
    let version = std::env::var_os("RUSTC")
        .and_then(|rustc| {
            std::process::Command::new(rustc)
                .arg("--version")
                .arg("--verbose")
                .output()
                .ok()
        })
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();
    if layout_identity::supported_compiler(&version, &target) {
        println!("cargo:rustc-cfg=sc_db_supported_layout");
    }
}
