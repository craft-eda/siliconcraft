//! The benchmark VM: the request body (pure) and the calls of the Compute API.
//!
//! A stockout does not show on the insert call. The call returns an operation, and the finished
//! operation carries the error list, with the code `ZONE_RESOURCE_POOL_EXHAUSTED` or
//! `ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS`. So `create` polls the zone operation itself and
//! reads that list ([`operation_stockout`]); the poller of the crate keeps only a status code and
//! the message of the first error.

use std::path::Path;

use anyhow::{Context, Result, bail};
use google_cloud_auth::credentials::{Builder as Auth, Credentials};
use google_cloud_compute_v1::client::{Disks, GlobalOperations, Images, Instances, ZoneOperations};
use google_cloud_compute_v1::errors::OperationError;
use google_cloud_compute_v1::model::{
    AccessConfig, AttachedDisk, AttachedDiskInitializeParams, Image, Instance, Metadata,
    NetworkInterface, Operation, Scheduling, ServiceAccount, attached_disk, metadata::Items,
    operation, scheduling,
};

use crate::profile::{
    self, CACHE_DEVICE_NAME, CACHE_DISK, ImageRef, KEEP_IMAGES, Profile, Provisioning,
};
use crate::startup::startup_script;

/// The service account of the VM, without the project.
pub const SERVICE_ACCOUNT: &str = "sc-ci-vm";

/// The disk type of the boot disk, in the zone (N4D supports Hyperdisk only).
const BOOT_DISK_TYPE: &str = "hyperdisk-balanced";

/// How many times `create` and `delete` ask the API to wait for an operation. One wait call
/// returns after at most about two minutes.
const MAX_WAITS: u32 = 10;

/// The attempt timeout of the operation clients. A wait call returns after at most about two
/// minutes, so the client must wait longer than that; a shorter timeout fails a wait that is
/// still going.
const WAIT_ATTEMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// The operation type of a preemption in the zone operations.
const PREEMPTED_TYPE: &str = "compute.instances.preempted";

/// What `create` needs.
#[derive(Clone, Debug)]
pub struct VmSpec {
    pub profile: &'static Profile,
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
/// the end of the maximum run duration of the profile. A shutdown from inside the guest only
/// stops the VM, which keeps an attached cache disk; the `cleanup` job deletes it, and `create`
/// deletes a stopped benchmark VM that still holds the disk ([`stale_holders`]).
fn scheduling(p: Provisioning, max_run_seconds: i64) -> Scheduling {
    let model = match p {
        Provisioning::Spot => scheduling::ProvisioningModel::Spot,
        Provisioning::Standard => scheduling::ProvisioningModel::Standard,
    };
    Scheduling::new()
        .set_provisioning_model(model)
        .set_instance_termination_action(scheduling::InstanceTerminationAction::Delete)
        .set_max_run_duration(
            google_cloud_compute_v1::model::Duration::new().set_seconds(max_run_seconds),
        )
}

/// The request body of the insert.
#[must_use]
pub fn instance(s: &VmSpec, boot_image: &str) -> Instance {
    let zone = &s.zone;
    let p = s.profile;
    let boot = AttachedDisk::new()
        .set_boot(true)
        .set_auto_delete(true)
        .set_initialize_params(
            AttachedDiskInitializeParams::new()
                .set_source_image(boot_image)
                .set_disk_type(format!("zones/{zone}/diskTypes/{BOOT_DISK_TYPE}"))
                .set_disk_size_gb(p.boot_disk_gb),
        );
    let mut disks = vec![boot];
    if p.cache_disk {
        disks.push(
            AttachedDisk::new()
                .set_source(format!("zones/{zone}/disks/{CACHE_DISK}"))
                .set_device_name(CACHE_DEVICE_NAME)
                .set_auto_delete(false)
                .set_mode(attached_disk::Mode::ReadWrite),
        );
    }
    Instance::new()
        .set_name(&s.name)
        .set_machine_type(format!("zones/{zone}/machineTypes/{}", p.machine_type))
        .set_scheduling(scheduling(s.provisioning, p.max_run_seconds))
        .set_disks(disks)
        .set_network_interfaces([NetworkInterface::new()
            .set_network("global/networks/default")
            .set_access_configs([AccessConfig::new().set_name("External NAT")])])
        .set_metadata(
            Metadata::new().set_items([
                Items::new()
                    .set_key("startup-script")
                    .set_value(startup_script(p.cache_disk)),
                Items::new().set_key("jit-config").set_value(&s.jit_config),
            ]),
        )
        .set_labels(p.labels(&s.label))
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

/// The instances that hold the cache disk and that `create` deletes first, from the `users` of
/// the disk (instance URLs). A benchmark VM holds it after a shutdown from inside the guest, which
/// only stops the VM. An instance with another name fails: it is not ours to delete.
///
/// # Errors
/// An instance whose name does not start with `prefix` holds the disk.
pub fn stale_holders(users: &[String], prefix: &str) -> Result<Vec<String>> {
    let names: Vec<&str> = users
        .iter()
        .map(|u| u.rsplit('/').next().unwrap_or(u))
        .collect();
    let foreign: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !n.starts_with(prefix))
        .collect();
    if !foreign.is_empty() {
        bail!(
            "the disk {CACHE_DISK} is attached to {}, which is not a benchmark VM",
            foreign.join(", ")
        );
    }
    Ok(names.into_iter().map(str::to_owned).collect())
}

/// What one attempt to create the VM ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Stockout,
    /// The profile is at its cap; no attempt was made.
    Cap,
}

/// The provisioning model to try next, if any. Only a stockout falls back, and only to a model
/// other than the one just tried.
#[must_use]
pub fn next_attempt(
    tried: Provisioning,
    fallback: Option<Provisioning>,
    outcome: Outcome,
) -> Option<Provisioning> {
    match outcome {
        Outcome::Stockout => fallback.filter(|f| *f != tried),
        Outcome::Created | Outcome::Cap => None,
    }
}

/// The lines `create` appends to `GITHUB_OUTPUT`: the model of the VM when it was created, else
/// the stockout.
#[must_use]
pub fn create_output(created: Option<Provisioning>) -> String {
    match created {
        Some(Provisioning::Spot) => "created=true\nprovisioning=spot\n".to_owned(),
        Some(Provisioning::Standard) => "created=true\nprovisioning=standard\n".to_owned(),
        None => "created=false\ncause=stockout\n".to_owned(),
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
    images: Images,
    globals: GlobalOperations,
}

async fn clients() -> Result<Clients> {
    let creds = credentials()?;
    let images = Images::builder()
        .with_credentials(creds.clone())
        .build()
        .await
        .context("cannot create the images client")?;
    let globals = GlobalOperations::builder()
        .with_credentials(creds.clone())
        .with_attempt_timeout(WAIT_ATTEMPT_TIMEOUT)
        .build()
        .await
        .context("cannot create the global operations client")?;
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
        .with_attempt_timeout(WAIT_ATTEMPT_TIMEOUT)
        .build()
        .await
        .context("cannot create the zone operations client")?;
    Ok(Clients {
        instances,
        zones,
        disks,
        images,
        globals,
    })
}

/// The result of one wait call: the operation it returned, `None` when the call timed out (the
/// operation is still running and the caller waits again; it counts as one of `MAX_WAITS`), or the
/// error of any other failure.
fn waited_operation(
    waited: std::result::Result<Operation, google_cloud_compute_v1::Error>,
) -> Result<Option<Operation>> {
    match waited {
        Ok(op) => Ok(Some(op)),
        Err(e) if e.is_timeout() => {
            eprintln!("note: a wait for the operation timed out; waiting again");
            Ok(None)
        }
        Err(e) => Err(anyhow::Error::new(e).context("cannot wait for the operation")),
    }
}

/// Waits until a global operation is done.
async fn finish_global(globals: &GlobalOperations, project: &str, mut op: Operation) -> Result<()> {
    for _ in 0..MAX_WAITS {
        if op.status == Some(operation::Status::Done) {
            return op
                .to_result()
                .map(|_| ())
                .map_err(|e| anyhow::anyhow!("{e}"));
        }
        let name = op.name.clone().context("an operation without a name")?;
        let waited = globals
            .wait()
            .set_project(project)
            .set_operation(name)
            .send()
            .await;
        if let Some(next) = waited_operation(waited)? {
            op = next;
        }
    }
    bail!("the operation did not finish after {MAX_WAITS} waits")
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
        let waited = zones
            .wait()
            .set_project(project)
            .set_zone(zone)
            .set_operation(name)
            .send()
            .await;
        if let Some(next) = waited_operation(waited)? {
            op = next;
        }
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

/// Creates the VM. A stockout is `created=false` and success; any other error fails. After a
/// stockout, `fallback` (when it differs from the model of `spec`) is tried once, with the same
/// name, label and JIT config.
///
/// # Errors
/// Any failure other than a stockout.
pub async fn create(spec: &VmSpec, fallback: Option<Provisioning>) -> Result<()> {
    let c = clients().await?;
    spec.profile.check_name(&spec.name)?;
    if spec.profile.cache_disk {
        let disk = c
            .disks
            .get()
            .set_project(&spec.project)
            .set_zone(&spec.zone)
            .set_disk(CACHE_DISK)
            .send()
            .await
            .with_context(|| format!("cannot read the disk {CACHE_DISK}"))?;
        for name in stale_holders(&disk.users, spec.profile.vm_prefix)? {
            println!("deleting {name}, which still holds the disk {CACHE_DISK}");
            delete_with(&c, &spec.project, &spec.zone, &name).await?;
        }
    }
    let listed = c
        .instances
        .list()
        .set_project(&spec.project)
        .set_zone(&spec.zone)
        .set_filter(spec.profile.list_filter())
        .send()
        .await
        .context("cannot list the instances")?;
    let active: Vec<String> = listed
        .items
        .iter()
        .filter(|i| profile::counts_toward_cap(i.status.as_ref()))
        .filter_map(|i| i.name.clone())
        .collect();
    if let Err(full) = profile::check_cap(spec.profile, &active, &spec.name) {
        eprintln!("{}", full.message(spec.profile));
        debug_assert_eq!(
            next_attempt(spec.provisioning, fallback, Outcome::Cap),
            None
        );
        return append_github_output(profile::cap_output());
    }
    let family_has_image = match spec.profile.boot {
        profile::BootSource::ProjectFamily { family, .. } => {
            match c
                .images
                .get_from_family()
                .set_project(&spec.project)
                .set_family(family)
                .send()
                .await
            {
                Ok(_) => true,
                Err(e) if is_not_found(&e) => false,
                Err(e) => return Err(e).context("cannot read the image family"),
            }
        }
        profile::BootSource::Image(_) => true,
    };
    let (boot_image, note) = profile::boot_image(spec.profile, &spec.project, family_has_image);
    if let Some(note) = note {
        println!("note: {note}");
    }
    let mut spec = spec.clone();
    loop {
        let outcome = insert(&c, &spec, &boot_image).await?;
        if outcome == Outcome::Stockout {
            eprintln!("no capacity in {}", spec.zone);
        }
        if let Some(next) = next_attempt(spec.provisioning, fallback, outcome) {
            println!(
                "fallback: no {:?} capacity, trying {next:?}",
                spec.provisioning
            );
            spec.provisioning = next;
            continue;
        }
        let used = (outcome == Outcome::Created).then_some(spec.provisioning);
        return append_github_output(&create_output(used));
    }
}

/// One insert of the instance; waits for the operation.
async fn insert(c: &Clients, spec: &VmSpec, boot_image: &str) -> Result<Outcome> {
    let (instances, zones) = (&c.instances, &c.zones);
    let op = instances
        .insert()
        .set_project(&spec.project)
        .set_zone(&spec.zone)
        .set_body(instance(spec, boot_image))
        .send()
        .await;
    let op = match op {
        Ok(op) => op,
        Err(e) if error_stockout(&e) => return Ok(Outcome::Stockout),
        Err(e) => return Err(e).context("cannot insert the instance"),
    };
    let op = finish(zones, &spec.project, &spec.zone, op).await?;
    if operation_stockout(&op) {
        return Ok(Outcome::Stockout);
    }
    match op.to_result() {
        Ok(_) => Ok(Outcome::Created),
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

/// The request body of the image insert: the boot disk of the VM, which is named like it.
#[must_use]
pub fn image_body(zone: &str, vm: &str, family: &str) -> Image {
    Image::new()
        .set_name(profile::image_name(family, vm))
        .set_family(family)
        .set_source_disk(format!("zones/{zone}/disks/{vm}"))
}

/// Stops the VM, creates an image of the family of the profile from its boot disk and deletes
/// all but the newest [`KEEP_IMAGES`] images of the family.
///
/// # Errors
/// The profile has no image family, or a call fails.
pub async fn image_create(profile: &Profile, project: &str, zone: &str, vm: &str) -> Result<()> {
    let Some(family) = profile.image_family else {
        bail!("the profile `{}` has no image family", profile.name);
    };
    profile.check_name(vm)?;
    let c = clients().await?;
    println!("stopping {vm}");
    let op = c
        .instances
        .stop()
        .set_project(project)
        .set_zone(zone)
        .set_instance(vm)
        .send()
        .await
        .context("cannot stop the instance")?;
    finish(&c.zones, project, zone, op)
        .await?
        .to_result()
        .map_err(|e| anyhow::anyhow!("the stop failed: {e}"))?;
    let name = profile::image_name(family, vm);
    println!("creating the image {name}");
    let op = c
        .images
        .insert()
        .set_project(project)
        .set_body(image_body(zone, vm, family))
        .send()
        .await
        .context("cannot create the image")?;
    finish_global(&c.globals, project, op).await?;
    let list = c
        .images
        .list()
        .set_project(project)
        .set_filter(format!("family = \"{family}\""))
        .send()
        .await
        .context("cannot list the images")?;
    let refs: Vec<ImageRef> = list
        .items
        .iter()
        .filter_map(|i| {
            Some(ImageRef {
                name: i.name.clone()?,
                id: i.id?,
            })
        })
        .collect();
    for old in profile::images_to_delete(&refs, KEEP_IMAGES) {
        println!("deleting the image {old}");
        let op = c
            .images
            .delete()
            .set_project(project)
            .set_image(&old)
            .send()
            .await
            .with_context(|| format!("cannot delete the image {old}"))?;
        finish_global(&c.globals, project, op).await?;
    }
    Ok(())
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

    fn spec(profile: &str, p: Provisioning) -> VmSpec {
        let profile = profile::find(profile).unwrap();
        VmSpec {
            profile,
            project: "proj".into(),
            zone: "us-east1-b".into(),
            name: format!("{}1-1-1", profile.vm_prefix),
            label: "gce-x-1".into(),
            provisioning: p,
            jit_config: "JIT".into(),
        }
    }

    fn keys(i: &Instance) -> Vec<&str> {
        i.metadata
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|x| x.key.as_deref().unwrap())
            .collect()
    }

    #[test]
    fn the_bench_instance_is_todays_vm() {
        let i = instance(&spec("bench", Provisioning::Spot), profile::DEBIAN);
        assert_eq!(i.name.as_deref(), Some("sc-bench-1-1-1"));
        assert_eq!(
            i.machine_type.as_deref(),
            Some("zones/us-east1-b/machineTypes/n4d-standard-16")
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
        assert_eq!(
            s.max_run_duration.as_ref().unwrap().seconds,
            Some(crate::profile::EMERGENCY_STOP_HOURS * 3600)
        );
        assert_eq!(i.disks.len(), 2);
        let boot = &i.disks[0];
        assert_eq!(boot.boot, Some(true));
        assert_eq!(boot.auto_delete, Some(true));
        let init = boot.initialize_params.as_ref().unwrap();
        assert_eq!(init.source_image.as_deref(), Some(profile::DEBIAN));
        assert_eq!(
            init.disk_type.as_deref(),
            Some("zones/us-east1-b/diskTypes/hyperdisk-balanced")
        );
        assert_eq!(init.disk_size_gb, Some(50));
        let cache = &i.disks[1];
        assert_eq!(
            cache.source.as_deref(),
            Some("zones/us-east1-b/disks/sc-bench-cache")
        );
        assert_eq!(cache.device_name.as_deref(), Some("cache"));
        assert_eq!(cache.auto_delete, Some(false));
        assert_eq!(cache.mode, Some(attached_disk::Mode::ReadWrite));
        assert_eq!(keys(&i), ["startup-script", "jit-config"]);
        assert_eq!(i.labels.get("runner").map(String::as_str), Some("gce-x-1"));
        assert_eq!(i.labels.get("profile").map(String::as_str), Some("bench"));
        assert_eq!(
            i.service_accounts[0].email.as_deref(),
            Some("sc-ci-vm@proj.iam.gserviceaccount.com")
        );
    }

    #[test]
    fn the_ci_instance_has_no_cache_disk_and_boots_from_the_given_image() {
        let img = "projects/proj/global/images/family/sc-ci-cache";
        let i = instance(&spec("ci", Provisioning::Spot), img);
        assert_eq!(
            i.machine_type.as_deref(),
            Some("zones/us-east1-b/machineTypes/n4d-highcpu-32")
        );
        assert_eq!(i.disks.len(), 1);
        let boot = &i.disks[0];
        assert_eq!(boot.auto_delete, Some(true));
        let init = boot.initialize_params.as_ref().unwrap();
        assert_eq!(init.source_image.as_deref(), Some(img));
        assert_eq!(init.disk_size_gb, Some(200));
        let s = i.scheduling.as_ref().unwrap();
        assert_eq!(
            s.instance_termination_action,
            Some(scheduling::InstanceTerminationAction::Delete)
        );
        assert_eq!(s.max_run_duration.as_ref().unwrap().seconds, Some(7200));
        assert_eq!(i.labels.get("profile").map(String::as_str), Some("ci"));
        assert_eq!(keys(&i), ["startup-script", "jit-config"]);
        let script = i.metadata.as_ref().unwrap().items[0]
            .value
            .as_deref()
            .unwrap();
        assert_eq!(script, startup_script(false));
    }

    #[test]
    fn standard_differs_only_in_the_provisioning_model() {
        let spot = instance(&spec("bench", Provisioning::Spot), profile::DEBIAN);
        let std = instance(&spec("bench", Provisioning::Standard), profile::DEBIAN);
        let s = std.scheduling.clone().unwrap();
        assert_eq!(
            s.provisioning_model,
            Some(scheduling::ProvisioningModel::Standard)
        );
        let mut a = spot;
        a.scheduling.as_mut().unwrap().provisioning_model = s.provisioning_model;
        assert_eq!(a, std);
    }

    #[test]
    fn the_image_body_names_the_boot_disk_of_the_vm() {
        let b = image_body("us-east1-b", "sc-ci-n7-1", "sc-ci-cache");
        assert_eq!(b.name.as_deref(), Some("sc-ci-cache-sc-ci-n7-1"));
        assert_eq!(b.family.as_deref(), Some("sc-ci-cache"));
        assert_eq!(
            b.source_disk.as_deref(),
            Some("zones/us-east1-b/disks/sc-ci-n7-1")
        );
    }

    #[test]
    fn a_timed_out_wait_waits_again() {
        let waited = Err(google_cloud_compute_v1::Error::timeout("deadline"));
        assert!(waited_operation(waited).unwrap().is_none());
    }

    #[test]
    fn another_wait_error_fails_and_a_returned_operation_is_kept() {
        let err = waited_operation(Err(google_cloud_compute_v1::Error::io("reset"))).unwrap_err();
        assert_eq!(err.to_string(), "cannot wait for the operation");
        let op = Operation::new().set_name("op-1");
        assert_eq!(waited_operation(Ok(op.clone())).unwrap(), Some(op));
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
        assert_eq!(
            stale_holders(&[], "sc-bench-").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_stopped_benchmark_vm_on_the_disk_is_deleted() {
        assert_eq!(
            stale_holders(&urls(&["sc-bench-7-1-1"]), "sc-bench-").unwrap(),
            ["sc-bench-7-1-1"]
        );
        assert_eq!(
            stale_holders(&urls(&["sc-bench-7-1-1", "sc-bench-8-2-1"]), "sc-bench-").unwrap(),
            ["sc-bench-7-1-1", "sc-bench-8-2-1"]
        );
    }

    #[test]
    fn another_instance_on_the_disk_fails_and_is_named() {
        let e = stale_holders(&urls(&["sc-bench-7-1-1", "dev-box"]), "sc-bench-").unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("dev-box"), "{msg}");
        assert!(msg.contains(CACHE_DISK), "{msg}");
        assert!(!msg.contains("sc-bench-7-1-1"), "{msg}");
        let e = stale_holders(&urls(&["my-sc-bench-1"]), "sc-bench-").unwrap_err();
        assert!(format!("{e:#}").contains("my-sc-bench-1"));
    }

    #[test]
    fn create_output_lines() {
        assert_eq!(
            create_output(Some(Provisioning::Spot)),
            "created=true\nprovisioning=spot\n"
        );
        assert_eq!(
            create_output(Some(Provisioning::Standard)),
            "created=true\nprovisioning=standard\n"
        );
        assert_eq!(create_output(None), "created=false\ncause=stockout\n");
    }

    #[test]
    fn only_a_stockout_falls_back_to_another_model() {
        use Provisioning::{Spot, Standard};
        let n = next_attempt;
        assert_eq!(n(Spot, Some(Standard), Outcome::Stockout), Some(Standard));
        assert_eq!(n(Spot, None, Outcome::Stockout), None);
        assert_eq!(n(Spot, Some(Spot), Outcome::Stockout), None);
        assert_eq!(n(Standard, Some(Standard), Outcome::Stockout), None);
        assert_eq!(n(Spot, Some(Standard), Outcome::Cap), None);
        assert_eq!(n(Spot, Some(Standard), Outcome::Created), None);
    }
}
