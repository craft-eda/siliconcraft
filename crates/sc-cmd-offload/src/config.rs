//! Reading the host configuration and the engine manifests (TOML) into the types of
//! `craft_worker::offload::config`.

use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_worker::codes;
use craft_worker::offload::config::{
    CONFIG_ENV, ConfigFile, Engine, Host, HostConfig, config_path,
};

/// The largest configuration or manifest file that is read, in bytes.
const FILE_CAP: u64 = 1024 * 1024;

/// The host configuration and the file it came from.
#[derive(Debug)]
pub struct Loaded {
    /// The configuration.
    pub file: ConfigFile,
    /// The file.
    pub path: PathBuf,
}

fn read_capped(path: &Path, code: &craft_api::diag::Code) -> Result<String, Diagnostic> {
    let err = |e: String| Diagnostic::new(code.clone(), format!("{}: {e}", path.display()));
    let len = std::fs::metadata(path)
        .map_err(|e| err(e.to_string()))?
        .len();
    if len > FILE_CAP {
        return Err(err(format!("{len} bytes, more than the cap of {FILE_CAP}")));
    }
    std::fs::read_to_string(path).map_err(|e| err(e.to_string()))
}

/// Reads and checks the host configuration: the file `given`, else the file of
/// `craft_worker::offload::config_path`.
///
/// # Errors
///
/// `WRK0229` when it cannot be found, `WRK0201` when it cannot be read or is not valid.
pub fn load(given: Option<&str>) -> Result<Loaded, Diagnostic> {
    let path = given
        .map(PathBuf::from)
        .or_else(config_path)
        .ok_or_else(|| {
            Diagnostic::new(
                codes::OFFLOAD_NO_CONFIG,
                format!("no offload configuration: set {CONFIG_ENV}, XDG_CONFIG_HOME or HOME"),
            )
        })?;
    if !path.is_file() {
        return Err(Diagnostic::new(
            codes::OFFLOAD_NO_CONFIG,
            format!("no offload configuration: {} is not a file", path.display()),
        ));
    }
    let text = read_capped(&path, &codes::OFFLOAD_CONFIG)?;
    let file: ConfigFile = toml::from_str(&text).map_err(|e| {
        Diagnostic::new(
            codes::OFFLOAD_CONFIG,
            format!("{}: {}", path.display(), e.message()),
        )
    })?;
    file.check()?;
    Ok(Loaded { file, path })
}

impl Loaded {
    /// The directory of the configuration file, the base of relative manifest paths.
    #[must_use]
    pub fn base(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    /// The configuration of host `alias`.
    ///
    /// # Errors
    ///
    /// `WRK0202` when there is none.
    pub fn host_config(&self, alias: &str) -> Result<&HostConfig, Diagnostic> {
        self.file.host(alias)
    }

    /// Host `alias`, opened. `job` cancels its transport commands.
    ///
    /// # Errors
    ///
    /// `WRK0202` when there is none, and the errors of [`HostConfig::open`].
    pub fn open(&self, alias: &str, job: Job) -> Result<Host, Diagnostic> {
        self.host_config(alias)?.open(alias, job)
    }

    /// The manifest of engine `name` of host `alias`.
    ///
    /// # Errors
    ///
    /// `WRK0202`, `WRK0203`, and `WRK0204` when the manifest cannot be read or is not valid.
    pub fn engine(&self, alias: &str, name: &str) -> Result<Engine, Diagnostic> {
        let hc = self.host_config(alias)?;
        let path = hc.engine_path(alias, name, self.base())?;
        let text = read_capped(&path, &codes::OFFLOAD_ENGINE_MANIFEST)?;
        let e: Engine = toml::from_str(&text).map_err(|e| {
            Diagnostic::new(
                codes::OFFLOAD_ENGINE_MANIFEST,
                format!("{}: {}", path.display(), e.message()),
            )
        })?;
        e.check(name)?;
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn fails<T: std::fmt::Debug>(r: Result<T, Diagnostic>, code: &str, part: &str) {
        let d = r.unwrap_err();
        assert_eq!(d.code().as_str(), code, "{}", d.message);
        assert!(d.message.contains(part), "`{}` lacks `{part}`", d.message);
    }

    #[test]
    fn configuration_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("offload.toml");
        let missing = p.display().to_string();
        fails(load(Some(&missing)), "WRK0229", "is not a file");
        std::fs::write(&p, "[host.here]\nroot = \"/srv/offload\"\nport = 22\n").unwrap();
        fails(load(Some(&missing)), "WRK0201", "unknown field `port`");
        std::fs::write(&p, "[host.here]\nroot = \"srv\"\n").unwrap();
        fails(
            load(Some(&missing)),
            "WRK0201",
            "`root` must be an absolute path",
        );
        std::fs::write(&p, vec![b'#'; 1024 * 1024 + 1]).unwrap();
        fails(load(Some(&missing)), "WRK0201", "more than the cap");
        std::fs::write(
            &p,
            "[host.here]\nroot = \"/srv/offload\"\nengines.test = \"test.toml\"\n",
        )
        .unwrap();
        let l = load(Some(&missing)).unwrap();
        fails(l.host_config("there"), "WRK0202", "no host `there`");
        fails(l.engine("here", "test"), "WRK0204", "test.toml");
        std::fs::write(
            d.path().join("test.toml"),
            "name = \"test\"\nversion = \"1\"\nentry = \"/bin/true\"\nextra = 1\n",
        )
        .unwrap();
        fails(l.engine("here", "test"), "WRK0204", "unknown field `extra`");
        std::fs::write(
            d.path().join("test.toml"),
            "name = \"test\"\nversion = \"1\"\nentry = [\"/bin/true\", \"-x\"]\n",
        )
        .unwrap();
        assert_eq!(
            l.engine("here", "test").unwrap().argv(),
            ["/bin/true", "-x"]
        );
    }
}
