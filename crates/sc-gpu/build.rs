//! Compiles the device kernels when `SC_NVCC` names the kernel compiler. Without it the crate
//! builds with no kernels and every call reports that.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(sc_gpu_kernels)");
    println!("cargo:rerun-if-env-changed=SC_NVCC");
    println!("cargo:rerun-if-changed=kernels/pattern.cu");
    let Some(nvcc) = std::env::var_os("SC_NVCC") else {
        return;
    };
    let Some(out) = std::env::var_os("OUT_DIR") else {
        return;
    };
    let fatbin = PathBuf::from(out).join("pattern.fatbin");
    let status = Command::new(&nvcc)
        // Atomic adds of doubles need compute capability 6.0. Machine code for each
        // architecture, so a driver older than the compiler need not translate the
        // intermediate form; that form is kept for a device newer than the list.
        .args([
            "-fatbin",
            "-O3",
            "-gencode",
            "arch=compute_60,code=[sm_60,sm_70,sm_75,sm_80,sm_86,sm_89,sm_90,compute_60]",
            "-o",
        ])
        .arg(&fatbin)
        .arg("kernels/pattern.cu")
        .status();
    match status {
        Ok(s) if s.success() => println!("cargo:rustc-cfg=sc_gpu_kernels"),
        Ok(s) => panic!(
            "SC_NVCC ({}) failed on kernels/pattern.cu: {s}",
            nvcc.display()
        ),
        Err(e) => panic!("SC_NVCC ({}) did not start: {e}", nvcc.display()),
    }
}
