//! The benchmark VM: the request body (pure) and the calls of the Compute API.
//!
//! A stockout does not show on the insert call. The call returns an operation, and the finished
//! operation carries the error list, with the code `ZONE_RESOURCE_POOL_EXHAUSTED` or
//! `ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS`. So `create` polls the zone operation itself and
//! reads that list ([`operation_stockout`]); the poller of the crate keeps only a status code and
//! the message of the first error.

use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use google_cloud_auth::credentials::{Builder as Auth, Credentials};
use google_cloud_compute_v1::client::{Disks, Instances, ZoneOperations};
use google_cloud_compute_v1::errors::OperationError;
use google_cloud_compute_v1::model::{
    AccessConfig, AttachedDisk, AttachedDiskInitializeParams, Instance, Metadata, NetworkInterface,
    Operation, Scheduling, ServiceAccount, attached_disk, metadata::Items, operation, scheduling,
};

use crate::startup::startup_script;

/// The machine type: 16 vCPU, 64 GB. N4D takes Hyperdisk only.
pub const MACHINE_TYPE: &str = "n4d-standard-16";

/// The longest run of a spot VM, in seconds.
pub const MAX_RUN_SECONDS: i64 = 4 * 3600;

/// The image family of the boot disk.
pub const BOOT_IMAGE: &str = "projects/debian-cloud/global/images/family/debian-13";

/// The persistent cache disk of the zone and its device name in the VM.
pub const CACHE_DISK: &str = "sc-bench-cache";
pub const CACHE_DEVICE_NAME: &str = "cache";

/// The service account of the VM, without the project.
pub const SERVICE_ACCOUNT: &str = "sc-ci-vm";

/// The disk type of the boot disk, in the zone (N4D supports Hyperdisk only).
const BOOT_DISK_TYPE: &str = "hyperdisk-balanced";

/// The boot disk size in GB.
const BOOT_DISK_GB: i64 = 50;

/// How many times `create` and `delete` ask the API to wait for an operation. One wait call
/// returns after at most about two minutes.
const MAX_WAITS: u32 = 10;

/// The operation type of a preemption in the zone operations.
const PREEMPTED_TYPE: &str = "compute.instances.preempted";

/// The provisioning model of the VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Provisioning {
    Spot,
    Standard,
}

/// What `create` needs.
#[derive(Clone, Debug)]
pub struct VmSpec {
    pub project: String,
    pub zone: String,
    pub name: String,
    /// The runner label, also the value of the label `runner` of the instance.
    pub label: String,
    pub provisioning: Provisioning,
    /// The JIT config of the runner, passed in the metadata key `jit-config`.
    pub jit_config: String,
}

/// The termination action `DELETE` applies when Compute Engine stops the VM: a preemption or
/// the end of [`MAX_RUN_SECONDS`]. A shutdown from inside the guest only stops the VM, which
/// keeps the cache disk attached; the `cleanup` job deletes it, and `create` deletes a stopped
/// benchmark VM that still holds the disk ([`stale_holders`]).
fn scheduling(p: Provisioning) -> Scheduling {
    let model = match p {
        Provisioning::Spot => scheduling::ProvisioningModel::Spot,
        Provisioning::Standard => scheduling::ProvisioningModel::Standard,
    };
    Scheduling::new()
        .set_provisioning_model(model)
        .set_instance_termination_action(scheduling::InstanceTerminationAction::Delete)
        .set_max_run_duration(
            google_cloud_compute_v1::model::Duration::new().set_seconds(MAX_RUN_SECONDS),
        )
}

/// The request body of the insert.
#[must_use]
pub fn instance(s: &VmSpec) -> Instance {
    let zone = &s.zone;
    let boot = AttachedDisk::new()
        .set_boot(true)
        .set_auto_delete(true)
        .set_initialize_params(
            AttachedDiskInitializeParams::new()
                .set_source_image(BOOT_IMAGE)
                .set_disk_type(format!("zones/{zone}/diskTypes/{BOOT_DISK_TYPE}"))
                .set_disk_size_gb(BOOT_DISK_GB),
        );
    let cache = AttachedDisk::new()
        .set_source(format!("zones/{zone}/disks/{CACHE_DISK}"))
        .set_device_name(CACHE_DEVICE_NAME)
        .set_auto_delete(false)
        .set_mode(attached_disk::Mode::ReadWrite);
    Instance::new()
        .set_name(&s.name)
        .set_machine_type(format!("zones/{zone}/machineTypes/{MACHINE_TYPE}"))
        .set_scheduling(scheduling(s.provisioning))
        .set_disks([boot, cache])
        .set_network_interfaces([NetworkInterface::new()
            .set_network("global/networks/default")
            .set_access_configs([AccessConfig::new().set_name("External NAT")])])
        .set_metadata(
            Metadata::new().set_items([
                Items::new()
                    .set_key("startup-script")
                    .set_value(startup_script()),
                Items::new().set_key("jit-config").set_value(&s.jit_config),
            ]),
        )
        .set_labels([("runner", s.label.as_str())])
        .set_service_accounts([ServiceAccount::new()
            .set_email(format!(
                "{SERVICE_ACCOUNT}@{}.iam.gserviceaccount.com",
                s.project
            ))
            .set_scopes(["https://www.googleapis.com/auth/cloud-platform"])])
}

/// Whether an operation error code means that the zone has no capacity.
#[must_use]
pub fn stockout_reason(code: &str) -> bool {
    matches!(
        code,
        "ZONE_RESOURCE_POOL_EXHAUSTED" | "ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS"
    )
}

/// Whether a finished operation failed for lack of capacity.
#[must_use]
pub fn operation_stockout(op: &Operation) -> bool {
    op.error.as_ref().is_some_and(|e| {
        e.errors
            .iter()
            .filter_map(|x| x.code.as_deref())
            .any(stockout_reason)
    })
}

/// Whether text names a stockout code as a whole word (codes are upper case with underscores).
#[must_use]
pub fn text_stockout(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_uppercase() || c == '_'))
        .any(stockout_reason)
}

/// Whether the error of the insert call itself is a stockout. The call normally succeeds and the
/// stockout comes on the finished operation ([`operation_stockout`]). The error of the call
/// does not expose a code field: the Compute error body (`error.errors[].reason`) is not part of
/// the `Status` of the crate (`google-cloud-gax` `error/rpc.rs`, `Status` has `code`, `message`,
/// `details`; `google-cloud-gax-internal` `http.rs:617` keeps the raw body only when the body is
/// no `Status`). So this reads the `Debug` form of the error, which includes the details and
/// the message, for the stockout codes. It is a best effort that no test of ours can reach
/// without the API.
#[must_use]
pub fn error_stockout(e: &google_cloud_compute_v1::Error) -> bool {
    text_stockout(&format!("{e:?}"))
}

/// Whether an HTTP status says the resource does not exist. `OperationError::Generic.status_code`
/// is the HTTP status of the operation (`google-cloud-compute-v1` `errors.rs:28-32` sets it from
/// `Operation.http_error_status_code`), so 404 is the right test there too.
#[must_use]
pub fn not_found_status(code: Option<u16>) -> bool {
    code == Some(404)
}

/// Whether a failed call says the resource does not exist.
#[must_use]
pub fn is_not_found(e: &google_cloud_compute_v1::Error) -> bool {
    not_found_status(e.http_status_code())
}

/// Whether the zone operation `op` is a preemption of the instance `name`: the last segment of
/// its target link is the name.
#[must_use]
pub fn is_preemption_of(op: &Operation, name: &str) -> bool {
    op.operation_type.as_deref() == Some(PREEMPTED_TYPE)
        && op.target_link.as_deref().and_then(|l| l.rsplit('/').next()) == Some(name)
}

/// The name prefix of every benchmark VM.
pub const VM_PREFIX: &str = "sc-bench-";

/// The instances that hold the cache disk and that `create` deletes first, from the `users` of
/// the disk (instance URLs). A benchmark VM holds it after a shutdown from inside the guest, which
/// only stops the VM. An instance with another name fails: it is not ours to delete.
///
/// # Errors
/// An instance whose name does not start with [`VM_PREFIX`] holds the disk.
pub fn stale_holders(users: &[String]) -> Result<Vec<String>> {
    let names: Vec<&str> = users
        .iter()
        .map(|u| u.rsplit('/').next().unwrap_or(u))
        .collect();
    let foreign: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !n.starts_with(VM_PREFIX))
        .collect();
    if !foreign.is_empty() {
        bail!(
            "the disk {CACHE_DISK} is attached to {}, which is not a benchmark VM",
            foreign.join(", ")
        );
    }
    Ok(names.into_iter().map(str::to_owned).collect())
}

/// The lines `create` appends to `GITHUB_OUTPUT`.
#[must_use]
pub fn create_output(created: bool) -> String {
    if created {
        "created=true\n".to_owned()
    } else {
        "created=false\ncause=stockout\n".to_owned()
    }
}

fn credentials() -> Result<Credentials> {
    Auth::default()
        .with_scopes(["https://www.googleapis.com/auth/cloud-platform"])
        .build()
        .context("cannot load the application default credentials")
}

struct Clients {
    instances: Instances,
    zones: ZoneOperations,
    disks: Disks,
}

async fn clients() -> Result<Clients> {
    let creds = credentials()?;
    let disks = Disks::builder()
        .with_credentials(creds.clone())
        .build()
        .await
        .context("cannot create the disks client")?;
    let instances = Instances::builder()
        .with_credentials(creds.clone())
        .build()
        .await
        .context("cannot create the instances client")?;
    let zones = ZoneOperations::builder()
        .with_credentials(creds)
        .build()
        .await
        .context("cannot create the zone operations client")?;
    Ok(Clients {
        instances,
        zones,
        disks,
    })
}

/// Waits until the operation is done.
async fn finish(
    zones: &ZoneOperations,
    project: &str,
    zone: &str,
    mut op: Operation,
) -> Result<Operation> {
    for _ in 0..MAX_WAITS {
        if op.status == Some(operation::Status::Done) {
            return Ok(op);
        }
        let name = op.name.clone().context("an operation without a name")?;
        op = zones
            .wait()
            .set_project(project)
            .set_zone(zone)
            .set_operation(name)
            .send()
            .await
            .context("cannot wait for the operation")?;
    }
    if op.status != Some(operation::Status::Done) {
        bail!("the operation did not finish after {MAX_WAITS} waits");
    }
    Ok(op)
}

fn append_github_output(text: &str) -> Result<()> {
    let Some(path) = std::env::var_os("GITHUB_OUTPUT") else {
        print!("{text}");
        return Ok(());
    };
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(Path::new(&path))
        .with_context(|| format!("cannot open {}", Path::new(&path).display()))?;
    std::io::Write::write_all(&mut f, text.as_bytes())?;
    Ok(())
}

/// Creates the VM. A stockout is `created=false` and success; any other error fails.
///
/// # Errors
/// Any failure other than a stockout.
pub async fn create(spec: &VmSpec) -> Result<()> {
    let c = clients().await?;
    let disk = c
        .disks
        .get()
        .set_project(&spec.project)
        .set_zone(&spec.zone)
        .set_disk(CACHE_DISK)
        .send()
        .await
        .with_context(|| format!("cannot read the disk {CACHE_DISK}"))?;
    for name in stale_holders(&disk.users)? {
        println!("deleting {name}, which still holds the disk {CACHE_DISK}");
        delete_with(&c, &spec.project, &spec.zone, &name).await?;
    }
    let (instances, zones) = (&c.instances, &c.zones);
    let op = instances
        .insert()
        .set_project(&spec.project)
        .set_zone(&spec.zone)
        .set_body(instance(spec))
        .send()
        .await;
    let op = match op {
        Ok(op) => op,
        Err(e) if error_stockout(&e) => {
            eprintln!("no capacity in {}", spec.zone);
            return append_github_output(&create_output(false));
        }
        Err(e) => return Err(e).context("cannot insert the instance"),
    };
    let op = finish(zones, &spec.project, &spec.zone, op).await?;
    if operation_stockout(&op) {
        eprintln!("no capacity in {}", spec.zone);
        return append_github_output(&create_output(false));
    }
    match op.to_result() {
        Ok(_) => append_github_output(&create_output(true)),
        Err(e) => bail!("the insert failed: {e}"),
    }
}

/// Deletes the VM; success when it does not exist.
///
/// # Errors
/// A failure other than "not found".
pub async fn delete(project: &str, zone: &str, name: &str) -> Result<()> {
    delete_with(&clients().await?, project, zone, name).await
}

async fn delete_with(c: &Clients, project: &str, zone: &str, name: &str) -> Result<()> {
    let op = match c
        .instances
        .delete()
        .set_project(project)
        .set_zone(zone)
        .set_instance(name)
        .send()
        .await
    {
        Ok(op) => op,
        Err(e) if is_not_found(&e) => {
            eprintln!("{name} is gone");
            return Ok(());
        }
        Err(e) => return Err(e).context("cannot delete the instance"),
    };
    let op = finish(&c.zones, project, zone, op).await?;
    match op.to_result() {
        Ok(_) => Ok(()),
        Err(OperationError::Generic(g))
            if not_found_status(g.status_code.and_then(|c| u16::try_from(c).ok())) =>
        {
            Ok(())
        }
        Err(e) => bail!("the delete failed: {e}"),
    }
}

/// Prints `preempted` when a preemption of the instance is on record, else `no`.
///
/// # Errors
/// The list call fails.
pub async fn preempted(project: &str, zone: &str, name: &str) -> Result<()> {
    let list = clients()
        .await?
        .zones
        .list()
        .set_project(project)
        .set_zone(zone)
        .set_filter(format!("operationType = \"{PREEMPTED_TYPE}\""))
        .send()
        .await
        .context("cannot list the zone operations")?;
    let hit = list.items.iter().any(|o| is_preemption_of(o, name));
    println!("{}", if hit { "preempted" } else { "no" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(p: Provisioning) -> VmSpec {
        VmSpec {
            project: "proj".into(),
            zone: "us-central1-a".into(),
            name: "sc-bench-1-1-1".into(),
            label: "gce-spot-1".into(),
            provisioning: p,
            jit_config: "JIT".into(),
        }
    }

    #[test]
    fn spot_instance_fields() {
        let i = instance(&spec(Provisioning::Spot));
        assert_eq!(i.name.as_deref(), Some("sc-bench-1-1-1"));
        assert_eq!(
            i.machine_type.as_deref(),
            Some("zones/us-central1-a/machineTypes/n4d-standard-16")
        );
        let s = i.scheduling.as_ref().unwrap();
        assert_eq!(
            s.provisioning_model,
            Some(scheduling::ProvisioningModel::Spot)
        );
        assert_eq!(
            s.instance_termination_action,
            Some(scheduling::InstanceTerminationAction::Delete)
        );
        assert_eq!(s.max_run_duration.as_ref().unwrap().seconds, Some(14400));
        assert_eq!(i.disks.len(), 2);
        let boot = &i.disks[0];
        assert_eq!(boot.boot, Some(true));
        assert_eq!(
            boot.initialize_params
                .as_ref()
                .unwrap()
                .source_image
                .as_deref(),
            Some("projects/debian-cloud/global/images/family/debian-13")
        );
        assert_eq!(
            boot.initialize_params
                .as_ref()
                .unwrap()
                .disk_type
                .as_deref(),
            Some("zones/us-central1-a/diskTypes/hyperdisk-balanced")
        );
        let cache = &i.disks[1];
        assert_eq!(
            cache.source.as_deref(),
            Some("zones/us-central1-a/disks/sc-bench-cache")
        );
        assert_eq!(cache.device_name.as_deref(), Some("cache"));
        assert_eq!(cache.auto_delete, Some(false));
        assert_eq!(cache.mode, Some(attached_disk::Mode::ReadWrite));
        let keys: Vec<_> = i
            .metadata
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|x| x.key.as_deref().unwrap())
            .collect();
        assert_eq!(keys, ["startup-script", "jit-config"]);
        assert_eq!(
            i.labels.get("runner").map(String::as_str),
            Some("gce-spot-1")
        );
        assert_eq!(
            i.service_accounts[0].email.as_deref(),
            Some("sc-ci-vm@proj.iam.gserviceaccount.com")
        );
    }

    #[test]
    fn standard_differs_only_in_the_provisioning_model() {
        let spot = instance(&spec(Provisioning::Spot));
        let std = instance(&spec(Provisioning::Standard));
        let s = std.scheduling.clone().unwrap();
        assert_eq!(
            s.provisioning_model,
            Some(scheduling::ProvisioningModel::Standard)
        );
        assert_eq!(
            s.instance_termination_action,
            Some(scheduling::InstanceTerminationAction::Delete)
        );
        assert_eq!(s.max_run_duration.as_ref().unwrap().seconds, Some(14400));
        let mut a = spot;
        a.scheduling.as_mut().unwrap().provisioning_model = s.provisioning_model;
        assert_eq!(a, std);
    }

    #[test]
    fn stockout_codes() {
        assert!(stockout_reason("ZONE_RESOURCE_POOL_EXHAUSTED"));
        assert!(stockout_reason("ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS"));
        assert!(!stockout_reason("QUOTA_EXCEEDED"));
    }

    fn failed(code: &str) -> Operation {
        Operation::new().set_error(
            operation::Error::new().set_errors([operation::error::Errors::new()
                .set_code(code)
                .set_message("m")]),
        )
    }

    #[test]
    fn a_stockout_is_read_from_the_error_list_of_the_operation() {
        assert!(operation_stockout(&failed("ZONE_RESOURCE_POOL_EXHAUSTED")));
        assert!(!operation_stockout(&failed("QUOTA_EXCEEDED")));
        assert!(!operation_stockout(&Operation::new()));
    }

    #[test]
    fn a_stockout_code_in_error_text_is_found_as_a_word() {
        assert!(text_stockout(
            "Status { details: [ErrorInfo { reason: \"ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS\" }] }"
        ));
        assert!(text_stockout("code ZONE_RESOURCE_POOL_EXHAUSTED."));
        assert!(!text_stockout(
            "QUOTA_EXCEEDED in ZONE_RESOURCE_POOL_EXHAUSTED_X"
        ));
        assert!(!text_stockout("nothing here"));
    }

    #[test]
    fn not_found_is_404_only() {
        assert!(not_found_status(Some(404)));
        assert!(!not_found_status(Some(403)));
        assert!(!not_found_status(None));
    }

    #[test]
    fn a_preemption_names_the_last_segment_of_the_target() {
        let op = Operation::new()
            .set_operation_type(PREEMPTED_TYPE)
            .set_target_link("https://x/compute/v1/projects/p/zones/z/instances/sc-bench-1-1-1");
        assert!(is_preemption_of(&op, "sc-bench-1-1-1"));
        assert!(!is_preemption_of(&op, "sc-bench-1-1"));
        let other = op.clone().set_operation_type("compute.instances.insert");
        assert!(!is_preemption_of(&other, "sc-bench-1-1-1"));
    }

    fn urls(names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|n| {
                format!("https://www.googleapis.com/compute/v1/projects/p/zones/z/instances/{n}")
            })
            .collect()
    }

    #[test]
    fn a_free_disk_needs_no_delete() {
        assert_eq!(stale_holders(&[]).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_stopped_benchmark_vm_on_the_disk_is_deleted() {
        assert_eq!(
            stale_holders(&urls(&["sc-bench-7-1-1"])).unwrap(),
            ["sc-bench-7-1-1"]
        );
        assert_eq!(
            stale_holders(&urls(&["sc-bench-7-1-1", "sc-bench-8-2-1"])).unwrap(),
            ["sc-bench-7-1-1", "sc-bench-8-2-1"]
        );
    }

    #[test]
    fn another_instance_on_the_disk_fails_and_is_named() {
        let e = stale_holders(&urls(&["sc-bench-7-1-1", "dev-box"])).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("dev-box"), "{msg}");
        assert!(msg.contains(CACHE_DISK), "{msg}");
        assert!(!msg.contains("sc-bench-7-1-1"), "{msg}");
        let e = stale_holders(&urls(&["my-sc-bench-1"])).unwrap_err();
        assert!(format!("{e:#}").contains("my-sc-bench-1"));
    }

    #[test]
    fn create_output_lines() {
        assert_eq!(create_output(true), "created=true\n");
        assert_eq!(create_output(false), "created=false\ncause=stockout\n");
    }
}
