//! The startup script of the VMs.
//!
//! It mounts the cache disk (when the profile has one; else `/mnt/cache` is a folder of the boot
//! disk, warm when the boot disk comes from the cache image), binds `/nix` and the cache directories from it, installs nix once,
//! installs the pinned Actions runner and runs it with the JIT config for one job. The VM shuts
//! down at the end whatever happened. A shutdown from inside the guest only stops the VM: the
//! `cleanup` job of the workflow deletes it, and the termination action `DELETE` (preemption,
//! max run duration) is the backstop.

use xtask::{RUNNER_SHA256_LINUX_X64 as SHA256_LINUX_X64, RUNNER_VERSION as VERSION};

/// The disk device of the cache disk: its `device_name` is `cache`.
pub const CACHE_DEVICE: &str = "/dev/disk/by-id/google-cache";

/// The user id of `runner`, fixed so the files on the cache disk keep their owner from boot to
/// boot.
pub const RUNNER_UID: u32 = 1001;

/// Written on the cache disk after a complete nix install. The install runs when it is missing,
/// not when `/nix/store` is empty, so a run that a preemption cut short is repaired.
pub const NIX_MARKER: &str = "/mnt/cache/.nix-installed";

/// The nix profile of `runner`, on the cache disk. A single-user install for a user other than
/// root puts its profile in `~/.local/state/nix/profiles`, on the boot disk, unless
/// `~/.nix-profile` is already a link: then nix uses the target of the link (nix 2.35.6
/// `src/libstore/profiles.cc`, `getDefaultProfile`). So the script makes the link on every boot,
/// before the install. Profiles under `/nix/var/nix/profiles` are also garbage collector roots.
pub const NIX_PROFILE: &str = "/nix/var/nix/profiles/per-user/runner/profile";

/// The text of the startup script.
#[must_use]
pub fn startup_script(cache_disk: bool) -> String {
    let disk = if cache_disk {
        format!(
            "DEV={CACHE_DEVICE}\nif ! blkid \"$DEV\" >/dev/null 2>&1; then\n  mkfs.ext4 -F -m 0 \"$DEV\"\nfi\nmkdir -p /mnt/cache\nmountpoint -q /mnt/cache || mount -o discard,defaults \"$DEV\" /mnt/cache"
        )
    } else {
        // No disk: the folder is on the boot disk, which may come from the cache image.
        "mkdir -p /mnt/cache".to_owned()
    };
    format!(
        r#"#!/bin/bash
# Written by `cargo xtask cloud vm create`. The steps run in a second script so that a failed
# step cannot stop the shutdown at the end.
cat > /usr/local/bin/sc-bench-boot.sh <<'BOOT'
set -euo pipefail
{disk}
mkdir -p /mnt/cache/nix /nix
mountpoint -q /nix || mount --bind /mnt/cache/nix /nix
id runner >/dev/null 2>&1 || useradd -m -u {RUNNER_UID} -s /bin/bash runner
mkdir -p /mnt/cache/cargo-home /mnt/cache/sccache
chown runner:runner /mnt/cache /mnt/cache/nix /mnt/cache/cargo-home /mnt/cache/sccache
apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq curl xz-utils git ca-certificates sudo
# The profile of runner lives on the cache disk: nix follows an existing ~/.nix-profile link.
mkdir -p /nix/var/nix/profiles/per-user/runner
chown runner:runner /nix/var /nix/var/nix /nix/var/nix/profiles /nix/var/nix/profiles/per-user /nix/var/nix/profiles/per-user/runner
ln -sfn {NIX_PROFILE} /home/runner/.nix-profile
chown -h runner:runner /home/runner/.nix-profile
if [ ! -e {NIX_MARKER} ] || [ ! -x {NIX_PROFILE}/bin/nix ]; then
  sudo -u runner -H bash -c 'curl -fsSL https://nixos.org/nix/install | sh -s -- --no-daemon'
  touch {NIX_MARKER}
fi
sudo -u runner -H bash -c 'mkdir -p ~/.config/nix && echo "experimental-features = nix-command flakes" > ~/.config/nix/nix.conf'
RUNNER=actions-runner-linux-x64-{VERSION}.tar.gz
rm -rf /opt/runner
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
  SCCACHE_DIR=/mnt/cache/sccache \
  SC_RESULT_CACHE=/mnt/cache/bench-results \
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
        let s = startup_script(true);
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
        let s = startup_script(true);
        let fmt = s.find("mkfs.ext4").unwrap();
        let guard = s.find("if ! blkid").unwrap();
        let mount = s.find("mount -o discard").unwrap();
        assert!(guard < fmt && fmt < mount);
    }

    #[test]
    fn the_environment_is_on_the_cache_disk() {
        let s = startup_script(true);
        for line in [
            "CARGO_HOME=/mnt/cache/cargo-home",
            "SCCACHE_DIR=/mnt/cache/sccache",
            "SC_RESULT_CACHE=/mnt/cache/bench-results",
            "SCCACHE_CACHE_SIZE=50G",
            "CARGO_INCREMENTAL=0",
        ] {
            assert!(s.contains(line), "{line}");
        }
    }

    /// The profile folder of `runner` and the chain above it, on the cache disk.
    const PROFILE_DIRS: [&str; 5] = [
        "/nix/var",
        "/nix/var/nix",
        "/nix/var/nix/profiles",
        "/nix/var/nix/profiles/per-user",
        "/nix/var/nix/profiles/per-user/runner",
    ];

    fn install_branch(s: &str) -> (usize, usize) {
        let guard = s.find("\nif [ ! -e ").unwrap();
        let fi = guard + s[guard..].find("\nfi\n").unwrap();
        (guard, fi)
    }

    #[test]
    fn the_profile_is_set_up_before_the_install_on_every_boot() {
        let s = startup_script(true);
        let (guard, fi) = install_branch(&s);
        let mkdir = s
            .find("\nmkdir -p /nix/var/nix/profiles/per-user/runner\n")
            .unwrap();
        let chown = s
            .find(&format!(
                "\nchown runner:runner {}\n",
                PROFILE_DIRS.join(" ")
            ))
            .unwrap();
        let link = s
            .find("\nln -sfn /nix/var/nix/profiles/per-user/runner/profile /home/runner/.nix-profile\n")
            .unwrap();
        let link_owner = s
            .find("\nchown -h runner:runner /home/runner/.nix-profile\n")
            .unwrap();
        let user = s.find("useradd -m -u 1001").unwrap();
        let bind = s.find("mount --bind /mnt/cache/nix /nix").unwrap();
        assert!(
            bind < mkdir && user < link,
            "after the bind mount and the user"
        );
        assert!(mkdir < chown && chown < link && link < link_owner);
        assert!(
            link_owner < guard,
            "the profile must be set up before the install branch"
        );
        assert_eq!(
            s.matches("ln -sfn").count(),
            1,
            "one link, not one per branch"
        );
        let body = guard + 1 + s[guard + 1..].find('\n').unwrap();
        assert!(
            !s[body..fi].contains("per-user"),
            "nothing of the profile in the branch"
        );
    }

    #[test]
    fn the_install_follows_the_marker_and_a_missing_nix() {
        let s = startup_script(true);
        let (guard, fi) = install_branch(&s);
        assert!(s[guard..].starts_with(&format!(
            "\nif [ ! -e {NIX_MARKER} ] || [ ! -x {NIX_PROFILE}/bin/nix ]; then\n"
        )));
        let touch = s.find(&format!("touch {NIX_MARKER}")).unwrap();
        let install = s.find("nixos.org/nix/install").unwrap();
        assert!(guard < install && install < touch && touch < fi);
        assert!(!s.contains("ls -A /nix/store"));
    }

    #[test]
    fn the_runner_finds_nix_through_its_path() {
        let s = startup_script(true);
        assert!(s.contains("PATH=\"/home/runner/.nix-profile/bin:"));
    }

    #[test]
    fn the_boot_script_stops_at_the_first_failed_step() {
        let s = startup_script(true);
        let start = s.find("<<'BOOT'\n").unwrap() + "<<'BOOT'\n".len();
        let end = s.find("\nBOOT\n").unwrap();
        assert!(s[start..end].starts_with("set -euo pipefail\n"));
        assert!(!s[..start].contains("set -e"));
    }

    #[test]
    fn without_a_cache_disk_nothing_is_mounted_or_formatted() {
        let s = startup_script(false);
        for word in ["blkid", "mkfs", "mount -o", CACHE_DEVICE] {
            assert!(!s.contains(word), "{word}");
        }
        assert!(s.contains("\nmkdir -p /mnt/cache\nmkdir -p /mnt/cache/nix /nix\n"));
        assert!(s.contains("mount --bind /mnt/cache/nix /nix"));
        for line in [
            "CARGO_HOME=/mnt/cache/cargo-home",
            "SCCACHE_DIR=/mnt/cache/sccache",
        ] {
            assert!(s.contains(line), "{line}");
        }
        assert!(s.trim_end().ends_with("shutdown -h now"));
    }

    #[test]
    fn the_two_scripts_differ_only_in_the_disk_lines() {
        let tail = |s: String| s[s.find("mkdir -p /mnt/cache/nix").unwrap()..].to_owned();
        assert_eq!(tail(startup_script(true)), tail(startup_script(false)));
    }

    #[test]
    fn the_runner_folder_of_an_image_is_replaced() {
        let s = startup_script(false);
        let rm = s.find("rm -rf /opt/runner\n").unwrap();
        let mk = s.find("mkdir -p /opt/runner").unwrap();
        let tar = s.find("tar xzf").unwrap();
        assert!(rm < mk && mk < tar);
    }

    #[test]
    fn the_shutdown_does_not_depend_on_the_steps() {
        let s = startup_script(true);
        let tail = &s[s.find("\nBOOT\n").unwrap()..];
        assert!(tail.contains("|| echo"));
    }
}
