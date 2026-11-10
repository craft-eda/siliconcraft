//! The startup script of the benchmark VM.
//!
//! It mounts the cache disk, binds `/nix` and the cache directories from it, installs nix once,
//! installs the pinned Actions runner and runs it with the JIT config for one job. The VM shuts
//! down at the end whatever happened, and the instance termination action deletes it.

use xtask::{RUNNER_SHA256_LINUX_X64 as SHA256_LINUX_X64, RUNNER_VERSION as VERSION};

/// The disk device of the cache disk: its `device_name` is `cache`.
pub const CACHE_DEVICE: &str = "/dev/disk/by-id/google-cache";

/// The user id of `runner`, fixed so the files on the cache disk keep their owner from boot to
/// boot.
pub const RUNNER_UID: u32 = 1001;

/// Written on the cache disk after a complete nix install. The install runs when it is missing,
/// not when `/nix/store` is empty, so a run that a preemption cut short is repaired.
pub const NIX_MARKER: &str = "/mnt/cache/.nix-installed";

/// The text of the startup script.
#[must_use]
pub fn startup_script() -> String {
    format!(
        r#"#!/bin/bash
# Written by `cargo xtask cloud vm create`. The steps run in a second script so that a failed
# step cannot stop the shutdown at the end.
cat > /usr/local/bin/sc-bench-boot.sh <<'BOOT'
set -euo pipefail
DEV={CACHE_DEVICE}
if ! blkid "$DEV" >/dev/null 2>&1; then
  mkfs.ext4 -F -m 0 "$DEV"
fi
mkdir -p /mnt/cache
mountpoint -q /mnt/cache || mount -o discard,defaults "$DEV" /mnt/cache
mkdir -p /mnt/cache/nix /nix
mountpoint -q /nix || mount --bind /mnt/cache/nix /nix
id runner >/dev/null 2>&1 || useradd -m -u {RUNNER_UID} -s /bin/bash runner
mkdir -p /mnt/cache/cargo-home /mnt/cache/target /mnt/cache/sccache
chown runner:runner /mnt/cache /mnt/cache/nix /mnt/cache/cargo-home /mnt/cache/target /mnt/cache/sccache
apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq curl xz-utils git ca-certificates sudo
if [ ! -e {NIX_MARKER} ]; then
  sudo -u runner -H bash -c 'curl -fsSL https://nixos.org/nix/install | sh -s -- --no-daemon'
  touch {NIX_MARKER}
fi
mkdir -p /nix/var/nix/profiles/per-user/runner
ln -sfn /nix/var/nix/profiles/per-user/runner/profile /home/runner/.nix-profile
chown -h runner:runner /home/runner/.nix-profile
sudo -u runner -H bash -c 'mkdir -p ~/.config/nix && echo "experimental-features = nix-command flakes" > ~/.config/nix/nix.conf'
RUNNER=actions-runner-linux-x64-{VERSION}.tar.gz
mkdir -p /opt/runner
cd /opt/runner
curl -fsSL -o "$RUNNER" "https://github.com/actions/runner/releases/download/v{VERSION}/$RUNNER"
echo "{SHA256_LINUX_X64}  $RUNNER" | sha256sum -c -
tar xzf "$RUNNER"
rm "$RUNNER"
./bin/installdependencies.sh
chown -R runner:runner /opt/runner
JIT=$(curl -fsS -H 'Metadata-Flavor: Google' http://metadata.google.internal/computeMetadata/v1/instance/attributes/jit-config)
sudo -u runner -H env \
  PATH="/home/runner/.nix-profile/bin:/usr/local/bin:/usr/bin:/bin" \
  CARGO_HOME=/mnt/cache/cargo-home \
  CARGO_TARGET_DIR=/mnt/cache/target \
  SCCACHE_DIR=/mnt/cache/sccache \
  SCCACHE_CACHE_SIZE=50G \
  CARGO_INCREMENTAL=0 \
  /opt/runner/run.sh --jitconfig "$JIT"
BOOT
bash /usr/local/bin/sc-bench-boot.sh || echo "sc-bench-boot failed with $?"
shutdown -h now
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_script_pins_runner() {
        let s = startup_script();
        assert!(s.contains(&format!("actions-runner-linux-x64-{VERSION}.tar.gz")));
        assert!(s.contains(SHA256_LINUX_X64));
        assert!(s.contains("sha256sum -c"));
        assert!(s.contains("/dev/disk/by-id/google-cache"));
        assert!(s.contains("mount --bind /mnt/cache/nix /nix"));
        assert!(s.contains("run.sh --jitconfig"));
        assert!(s.trim_end().ends_with("shutdown -h now"));
    }

    #[test]
    fn the_disk_is_formatted_only_without_a_file_system() {
        let s = startup_script();
        let fmt = s.find("mkfs.ext4").unwrap();
        let guard = s.find("if ! blkid").unwrap();
        let mount = s.find("mount -o discard").unwrap();
        assert!(guard < fmt && fmt < mount);
    }

    #[test]
    fn the_environment_is_on_the_cache_disk() {
        let s = startup_script();
        for line in [
            "CARGO_HOME=/mnt/cache/cargo-home",
            "CARGO_TARGET_DIR=/mnt/cache/target",
            "SCCACHE_DIR=/mnt/cache/sccache",
            "SCCACHE_CACHE_SIZE=50G",
            "CARGO_INCREMENTAL=0",
        ] {
            assert!(s.contains(line), "{line}");
        }
    }

    #[test]
    fn the_profile_link_is_made_on_every_boot_and_the_install_follows_the_marker() {
        let s = startup_script();
        let guard = s.find(&format!("if [ ! -e {NIX_MARKER} ]")).unwrap();
        let fi = guard + s[guard..].find("\nfi\n").unwrap();
        let link = s
            .find("ln -sfn /nix/var/nix/profiles/per-user/runner/profile /home/runner/.nix-profile")
            .unwrap();
        assert!(link > fi, "the link must be outside the install branch");
        let touch = s.find(&format!("touch {NIX_MARKER}")).unwrap();
        let install = s.find("nixos.org/nix/install").unwrap();
        assert!(guard < install && install < touch && touch < fi);
        assert!(!s.contains("ls -A /nix/store"));
        assert!(s.contains("useradd -m -u 1001"));
    }

    #[test]
    fn the_boot_script_stops_at_the_first_failed_step() {
        let s = startup_script();
        let start = s.find("<<'BOOT'\n").unwrap() + "<<'BOOT'\n".len();
        let end = s.find("\nBOOT\n").unwrap();
        assert!(s[start..end].starts_with("set -euo pipefail\n"));
        assert!(!s[..start].contains("set -e"));
    }

    #[test]
    fn the_shutdown_does_not_depend_on_the_steps() {
        let s = startup_script();
        let tail = &s[s.find("\nBOOT\n").unwrap()..];
        assert!(tail.contains("|| echo"));
    }
}
