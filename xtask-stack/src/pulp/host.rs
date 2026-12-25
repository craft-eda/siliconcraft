//! The host: files, `git`, the load average, the physical cores and the machine row of a result.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use sha2::{Digest as _, Sha256};

use super::results::Machine;

pub(crate) fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

pub(crate) fn load_average() -> String {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    text.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

pub(crate) fn git(root: &Path, args: &[&str]) -> String {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// The number of physical cores: the distinct (package, core) pairs of the CPU topology in
/// `/sys/devices/system/cpu`; the logical processor count when that cannot be read.
#[cfg(not(target_os = "macos"))]
pub(crate) fn physical_cores() -> u32 {
    let mut seen = std::collections::BTreeSet::new();
    if let Ok(dir) = std::fs::read_dir("/sys/devices/system/cpu") {
        for e in dir.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !name
                .strip_prefix("cpu")
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty())
            {
                continue;
            }
            let t = e.path().join("topology");
            let get = |f: &str| {
                std::fs::read_to_string(t.join(f))
                    .ok()
                    .map(|x| x.trim().to_owned())
            };
            if let (Some(p), Some(c)) = (get("physical_package_id"), get("core_id")) {
                seen.insert((p, c));
            }
        }
    }
    u32::try_from(seen.len())
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or_else(|| u32::try_from(machine().cores).unwrap_or(1).max(1))
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn machine() -> Machine {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let cpu_model = cpuinfo
        .lines()
        .find(|l| l.starts_with("model name"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_owned())
        .unwrap_or_default();
    let cores = cpuinfo
        .lines()
        .filter(|l| l.starts_with("processor"))
        .count() as u64;
    let mem_total_mib = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| {
            let l = t.lines().find(|l| l.starts_with("MemTotal:"))?.to_owned();
            l.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .unwrap_or(0)
        / 1024;
    let id = std::fs::read("/etc/machine-id").unwrap_or_default();
    Machine {
        host_id: sha256_hex(&id)[..16].to_owned(),
        cpu_model,
        cores,
        mem_total_mib,
        kernel: std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .unwrap_or_default()
            .trim()
            .to_owned(),
    }
}

/// The physical cores of the host, as the system reports them; the logical processor count
/// when it does not.
#[cfg(target_os = "macos")]
pub(crate) fn physical_cores() -> u32 {
    sysinfo::System::physical_core_count()
        .ok()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| u32::try_from(machine().cores).unwrap_or(1).max(1))
}

/// The host as macOS reports it (there is no `/proc`): the brand of the first processor, the
/// logical processor count, the installed memory and the kernel version; `host_id` is of the
/// host name (macOS has no `/etc/machine-id`).
#[cfg(target_os = "macos")]
pub(crate) fn machine() -> Machine {
    let mut sys = sysinfo::System::new().ok();
    if let Some(s) = sys.as_mut() {
        s.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
        s.refresh_memory();
    }
    let cpu_model = sys
        .as_ref()
        .and_then(|s| s.cpus().first().map(|c| c.brand().trim().to_owned()))
        .unwrap_or_default();
    let cores = sys.as_ref().map_or(0, |s| s.cpus().len() as u64);
    let mem_total_mib = sys.as_ref().map_or(0, sysinfo::System::total_memory) / (1024 * 1024);
    let name = sysinfo::System::host_name().unwrap_or_default();
    Machine {
        host_id: sha256_hex(name.as_bytes())[..16].to_owned(),
        cpu_model,
        cores,
        mem_total_mib,
        kernel: sysinfo::System::kernel_version().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    // macOS has no `/proc` and no `/sys`: the host comes from the system, never zeros (a memory
    // cap of 0 would kill every step at once, and one thread would be the default).
    #[test]
    #[cfg(target_os = "macos")]
    fn the_host_is_read_on_macos() {
        let m = super::machine();
        assert!(m.cores > 0 && m.mem_total_mib > 0, "{m:?}");
        assert!(!m.cpu_model.is_empty() && !m.kernel.is_empty(), "{m:?}");
        assert_eq!(m.host_id.len(), 16);
        let p = u64::from(super::physical_cores());
        assert!(p > 0 && p <= m.cores, "{p} physical of {} logical", m.cores);
    }
}
