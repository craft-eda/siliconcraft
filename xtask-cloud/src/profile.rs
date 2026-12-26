//! The VM profiles: one row per kind of VM, and the pure decisions that follow from a row.
//!
//! `bench` is the VM of the scheduled benchmark (a persistent cache disk, a fixed machine).
//! `ci` is the VM of the gate (`.github/workflows/ci.yml`, `nightly.yml`): no persistent disk,
//! a boot disk from the cache image of the family `sc-ci-cache`, and a cap of three at once.

use anyhow::{Result, bail};
use clap::ValueEnum;
use google_cloud_compute_v1::model::instance::Status;

/// The provisioning model of the VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Provisioning {
    Spot,
    Standard,
}

/// Where the boot disk comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootSource {
    /// A fixed image, a full resource name.
    Image(&'static str),
    /// The latest image of a family of the project, with the base image as the fallback while
    /// the family has none.
    ProjectFamily {
        family: &'static str,
        fallback: &'static str,
    },
}

/// One kind of VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The name on the command line and the value of the label `profile`.
    pub name: &'static str,
    pub machine_type: &'static str,
    pub provisioning: Provisioning,
    pub boot: BootSource,
    pub boot_disk_gb: i64,
    /// Whether the persistent cache disk [`CACHE_DISK`] is attached.
    pub cache_disk: bool,
    /// The longest run in seconds. Compute Engine deletes the VM then.
    pub max_run_seconds: i64,
    /// The most VMs of the profile that run at once.
    pub max_vms: usize,
    /// The name prefix of every VM of the profile.
    pub vm_prefix: &'static str,
    /// The image family `image create` writes, if the profile has one.
    pub image_family: Option<&'static str>,
}

/// The emergency stop of the benchmark VM in hours: the longest the nightly may run. The VM is
/// deleted then, and the job (`timeout-minutes` of `bench` in `.github/workflows/bench-nightly.yml`)
/// ends at the same time. It is no budget of the benchmark: each stage of each design has its own
/// CPU limit (`bench/corpus/pnr-budgets.toml`) and the job has no other. A test checks the
/// workflow against this number.
pub const EMERGENCY_STOP_HOURS: i64 = 20;

/// The base image: Debian 13.
pub const DEBIAN: &str = "projects/debian-cloud/global/images/family/debian-13";

/// The persistent cache disk of the zone and its device name in the VM.
pub const CACHE_DISK: &str = "sc-bench-cache";
pub const CACHE_DEVICE_NAME: &str = "cache";

/// How many images of a family stay.
pub const KEEP_IMAGES: usize = 3;

/// The profiles. `bench` first: it is the default.
///
/// `ci` takes `n4d-highcpu-32` (64 GB), standard provisioning (a reclaimed spot VM fails the run): the family of the benchmark VM, so the zone, the Hyperdisk
/// boot disk and the quota the owner already set up apply; 32 vCPU as decided in the issue.
/// Three of them at once need 96 vCPU of N4D quota in the region, next to the 16 of the
/// benchmark VM.
pub const PROFILES: [Profile; 2] = [
    Profile {
        name: "bench",
        machine_type: "n4d-standard-16",
        provisioning: Provisioning::Spot,
        boot: BootSource::Image(DEBIAN),
        boot_disk_gb: 50,
        cache_disk: true,
        max_run_seconds: EMERGENCY_STOP_HOURS * 3600,
        max_vms: 1,
        vm_prefix: "sc-bench-",
        image_family: None,
    },
    Profile {
        name: "ci",
        machine_type: "n4d-highcpu-32",
        provisioning: Provisioning::Standard,
        boot: BootSource::ProjectFamily {
            family: "sc-ci-cache",
            fallback: DEBIAN,
        },
        boot_disk_gb: 200,
        cache_disk: false,
        max_run_seconds: 2 * 3600,
        max_vms: 3,
        vm_prefix: "sc-ci-",
        image_family: Some("sc-ci-cache"),
    },
];

/// The default profile name.
pub const DEFAULT_PROFILE: &str = "bench";

/// The profile of a name, for the command line.
///
/// # Errors
/// The name is no profile; the message lists the names.
pub fn find(name: &str) -> Result<&'static Profile, String> {
    PROFILES.iter().find(|p| p.name == name).ok_or_else(|| {
        let names: Vec<&str> = PROFILES.iter().map(|p| p.name).collect();
        format!("no profile `{name}`; the profiles are {}", names.join(", "))
    })
}

impl Profile {
    /// The labels of an instance of the profile: `profile` and `runner`.
    #[must_use]
    pub fn labels<'a>(&'a self, runner: &'a str) -> [(&'a str, &'a str); 2] {
        [("profile", self.name), ("runner", runner)]
    }

    /// The filter of the instance list that finds the VMs of the profile.
    #[must_use]
    pub fn list_filter(&self) -> String {
        format!("labels.profile = \"{}\"", self.name)
    }

    /// Whether the name is one the profile may create.
    ///
    /// # Errors
    /// The name does not start with the prefix of the profile.
    pub fn check_name(&self, name: &str) -> Result<()> {
        if !name.starts_with(self.vm_prefix) {
            bail!(
                "the name {name} of a `{}` VM must start with {}",
                self.name,
                self.vm_prefix
            );
        }
        Ok(())
    }
}

/// Whether an instance counts toward the cap: one that runs or is on its way to run. A stopped
/// VM costs no CPU and the `cleanup` job deletes it.
#[must_use]
pub fn counts_toward_cap(status: Option<&Status>) -> bool {
    !matches!(
        status,
        Some(Status::Stopped | Status::Terminated | Status::Stopping)
    )
}

/// A refusal of `create`: the profile has its VMs at once already.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapReached {
    pub running: Vec<String>,
    pub max: usize,
}

impl CapReached {
    /// The message of the refusal.
    #[must_use]
    pub fn message(&self, profile: &Profile) -> String {
        format!(
            "{} of {} `{}` VMs run already ({}); the cap is reached",
            self.running.len(),
            self.max,
            profile.name,
            self.running.join(", ")
        )
    }
}

/// The cap decision from the names of the active VMs of the profile. A VM named `name` (a retry
/// of the same create) is not counted.
///
/// # Errors
/// The profile has its maximum of active VMs besides `name` already.
pub fn check_cap(profile: &Profile, active: &[String], name: &str) -> Result<(), CapReached> {
    let others: Vec<String> = active.iter().filter(|n| *n != name).cloned().collect();
    if others.len() >= profile.max_vms {
        return Err(CapReached {
            running: others,
            max: profile.max_vms,
        });
    }
    Ok(())
}

/// The lines `create` appends to `GITHUB_OUTPUT` for a refusal by the cap.
#[must_use]
pub fn cap_output() -> &'static str {
    "created=false\ncause=cap\n"
}

/// The boot image of the request and a note to print when the family had none.
#[must_use]
pub fn boot_image(
    profile: &Profile,
    project: &str,
    family_has_image: bool,
) -> (String, Option<String>) {
    match profile.boot {
        BootSource::Image(i) => (i.to_owned(), None),
        BootSource::ProjectFamily { family, fallback } => {
            if family_has_image {
                (
                    format!("projects/{project}/global/images/family/{family}"),
                    None,
                )
            } else {
                (
                    fallback.to_owned(),
                    Some(format!(
                        "the image family {family} has no image yet: booting {fallback} \
                         (this run builds the cache from scratch)"
                    )),
                )
            }
        }
    }
}

/// An image of a family: the name and the numeric id (it grows with creation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRef {
    pub name: String,
    pub id: u64,
}

/// The names of the images to delete: all but the newest `keep`. The id decides the age, because
/// the creation time strings carry a time zone offset that changes with the season.
#[must_use]
pub fn images_to_delete(images: &[ImageRef], keep: usize) -> Vec<String> {
    let mut sorted: Vec<&ImageRef> = images.iter().collect();
    sorted.sort_by(|a, b| b.id.cmp(&a.id).then_with(|| a.name.cmp(&b.name)));
    sorted.iter().skip(keep).map(|i| i.name.clone()).collect()
}

/// The name of the image made from the VM `vm`.
#[must_use]
pub fn image_name(family: &str, vm: &str) -> String {
    format!("{family}-{vm}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bench() -> &'static Profile {
        find("bench").unwrap()
    }
    fn ci() -> &'static Profile {
        find("ci").unwrap()
    }

    #[test]
    fn the_table_has_unique_names_and_the_default_exists() {
        let mut names: Vec<_> = PROFILES.iter().map(|p| p.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PROFILES.len());
        assert!(find(DEFAULT_PROFILE).is_ok());
        assert!(PROFILES.iter().all(|p| p.vm_prefix.ends_with('-')));
    }

    #[test]
    fn bench_is_todays_vm() {
        let p = bench();
        assert_eq!(p.machine_type, "n4d-standard-16");
        assert_eq!(p.provisioning, Provisioning::Spot);
        assert_eq!(p.boot, BootSource::Image(DEBIAN));
        assert!(p.cache_disk);
        assert_eq!(p.max_run_seconds, 72000);
        assert_eq!(p.max_vms, 1);
        assert_eq!(p.vm_prefix, "sc-bench-");
        assert_eq!(p.image_family, None);
    }

    /// The text of the first `timeout-minutes:` after `marker` in the workflow of the nightly.
    fn timeout_after(marker: &str) -> i64 {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let path = std::path::Path::new(&dir).join("../.github/workflows/bench-nightly.yml");
        let text = std::fs::read_to_string(&path).unwrap();
        let at = text
            .find(marker)
            .unwrap_or_else(|| panic!("no `{marker}` in the workflow"));
        let rest = &text[at..];
        let line = rest
            .lines()
            .find(|l| l.trim_start().starts_with("timeout-minutes:"))
            .unwrap_or_else(|| panic!("no timeout-minutes after `{marker}`"));
        line.split(':')
            .nth(1)
            .and_then(|v| v.split('#').next())
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_else(|| panic!("a timeout that is no number: {line}"))
    }

    #[test]
    fn the_job_ends_with_the_vm_and_the_sweep_ends_before_them() {
        let vm = bench().max_run_seconds / 60;
        assert_eq!(vm, EMERGENCY_STOP_HOURS * 60);
        // The job timeout is the emergency stop: one number, here.
        assert_eq!(timeout_after("\n  bench:\n"), vm);
        // The sweep step stops earlier, so the steps after it (the rows, the upload and the pull
        // request) still run: the VM boots and the runner starts before the job, and the build
        // before the sweep takes time.
        let sweep = timeout_after("name: Place and route");
        assert!(
            sweep <= vm - 120 && sweep >= vm - 240,
            "{sweep} against {vm}"
        );
    }

    #[test]
    fn ci_is_a_32_vcpu_standard_vm_without_a_cache_disk() {
        let p = ci();
        assert_eq!(p.machine_type, "n4d-highcpu-32");
        assert_eq!(p.provisioning, Provisioning::Standard);
        assert!(!p.cache_disk);
        assert_eq!(p.max_run_seconds, 7200);
        assert_eq!(p.max_vms, 3);
        assert_eq!(p.image_family, Some("sc-ci-cache"));
    }

    #[test]
    fn an_unknown_profile_lists_the_known_ones() {
        let e = find("fast").unwrap_err();
        assert!(e.contains("`fast`") && e.contains("bench, ci"), "{e}");
    }

    #[test]
    fn labels_and_filter_name_the_profile() {
        assert_eq!(
            ci().labels("gce-ci-1-1"),
            [("profile", "ci"), ("runner", "gce-ci-1-1")]
        );
        assert_eq!(ci().list_filter(), "labels.profile = \"ci\"");
    }

    #[test]
    fn a_name_needs_the_prefix_of_the_profile() {
        assert!(ci().check_name("sc-ci-7-1").is_ok());
        let e = ci().check_name("sc-bench-7-1").unwrap_err();
        assert!(format!("{e}").contains("sc-ci-"));
        assert!(bench().check_name("sc-ci-7-1").is_err());
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_cap_admits_up_to_the_maximum() {
        assert!(check_cap(ci(), &[], "sc-ci-4").is_ok());
        assert!(check_cap(ci(), &names(&["sc-ci-1", "sc-ci-2"]), "sc-ci-4").is_ok());
    }

    #[test]
    fn the_cap_refuses_at_the_maximum_and_names_the_holders() {
        let active = names(&["sc-ci-1", "sc-ci-2", "sc-ci-3"]);
        let e = check_cap(ci(), &active, "sc-ci-4").unwrap_err();
        assert_eq!(e.max, 3);
        let m = e.message(ci());
        assert!(m.contains("3 of 3") && m.contains("sc-ci-2"), "{m}");
        let e = check_cap(bench(), &names(&["sc-bench-1"]), "sc-bench-2").unwrap_err();
        assert_eq!(e.running, ["sc-bench-1"]);
    }

    #[test]
    fn the_cap_does_not_count_the_vm_itself() {
        let active = names(&["sc-ci-1", "sc-ci-2", "sc-ci-4"]);
        assert!(check_cap(ci(), &active, "sc-ci-4").is_ok());
    }

    #[test]
    fn a_stopped_vm_does_not_count() {
        assert!(counts_toward_cap(Some(&Status::Running)));
        assert!(counts_toward_cap(Some(&Status::Provisioning)));
        assert!(counts_toward_cap(None));
        assert!(!counts_toward_cap(Some(&Status::Stopped)));
        assert!(!counts_toward_cap(Some(&Status::Terminated)));
    }

    #[test]
    fn the_cap_output_names_the_cause() {
        assert_eq!(cap_output(), "created=false\ncause=cap\n");
    }

    #[test]
    fn the_ci_boot_disk_is_the_family_or_the_fallback_with_a_note() {
        let (img, note) = boot_image(ci(), "proj", true);
        assert_eq!(img, "projects/proj/global/images/family/sc-ci-cache");
        assert!(note.is_none());
        let (img, note) = boot_image(ci(), "proj", false);
        assert_eq!(img, DEBIAN);
        assert!(note.unwrap().contains("sc-ci-cache has no image yet"));
        let (img, note) = boot_image(bench(), "proj", true);
        assert_eq!((img.as_str(), note), (DEBIAN, None));
    }

    fn img(name: &str, id: u64) -> ImageRef {
        ImageRef {
            name: name.to_owned(),
            id,
        }
    }

    #[test]
    fn the_newest_images_stay() {
        let all = [
            img("c", 30),
            img("a", 10),
            img("d", 40),
            img("b", 20),
            img("e", 50),
        ];
        assert_eq!(images_to_delete(&all, 3), ["b", "a"]);
        assert_eq!(images_to_delete(&all[..3], 3), Vec::<String>::new());
        assert_eq!(images_to_delete(&[], 3), Vec::<String>::new());
    }

    #[test]
    fn the_age_is_the_id_and_not_the_name() {
        let all = [img("z-old", 1), img("a-new", 9)];
        assert_eq!(images_to_delete(&all, 1), ["z-old"]);
    }

    #[test]
    fn the_image_name_carries_the_family_and_the_vm() {
        assert_eq!(
            image_name("sc-ci-cache", "sc-ci-n7-1"),
            "sc-ci-cache-sc-ci-n7-1"
        );
    }
}
