use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default = "d_listen")]
    pub listen: String,
    /// OTLP/HTTP endpoint apps in recording environments export to (prtwin-ingest).
    #[serde(default = "d_otlp")]
    pub otlp_endpoint_for_envs: String,
    /// URL the Python run workers use to call back into this control plane.
    #[serde(default = "d_self")]
    pub self_url: String,
    #[serde(default)]
    pub python: PythonConfig,
    pub control_db_url: String,
    pub redis_url: String,
    pub state_dir: PathBuf,
    pub storage: StorageConfig,
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub pricing: Pricing,
    #[serde(default)]
    pub github: GithubConfig,
    #[serde(default)]
    pub replay: ReplayConfig,
    #[serde(default)]
    pub repos: BTreeMap<String, RepoConfig>,
}

fn d_listen() -> String {
    "0.0.0.0:8080".into()
}
fn d_otlp() -> String {
    "http://host.docker.internal:4318".into()
}
fn d_self() -> String {
    "http://127.0.0.1:8080".into()
}

/// Where the Python data and replay plane (prtwin-subset, prtwin-replay) is installed.
#[derive(Debug, Clone, Deserialize)]
pub struct PythonConfig {
    pub bin_dir: PathBuf,
}
impl Default for PythonConfig {
    fn default() -> Self {
        Self { bin_dir: PathBuf::from("python/.venv/bin") }
    }
}
impl PythonConfig {
    pub fn bin(&self, name: &str) -> String {
        self.bin_dir.join(name).to_string_lossy().to_string()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum StorageConfig {
    /// ZFS datasets: golden snapshots are `zfs snapshot`, environments are `zfs clone`.
    Zfs {
        dataset: String,
        #[serde(default = "d_zfs")]
        zfs_bin: String,
    },
    /// overlayfs: the sealed golden dir is a read only lower layer, each env gets its own upper layer.
    Overlay {},
}
fn d_zfs() -> String {
    "zfs".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuntimeConfig {
    Docker {
        #[serde(default = "d_network")]
        network: String,
        #[serde(default = "d_pg_image")]
        pg_image: String,
        #[serde(default)]
        resources: Resources,
    },
    Kubernetes {
        #[serde(default = "d_pg_image")]
        pg_image: String,
        /// Node label selecting the node(s) that hold the ZFS pool.
        #[serde(default = "d_node_selector")]
        storage_node_selector: BTreeMap<String, String>,
        #[serde(default)]
        resources: Resources,
    },
}
fn d_network() -> String {
    "prtwin".into()
}
fn d_pg_image() -> String {
    "postgres:16-alpine".into()
}
fn d_node_selector() -> BTreeMap<String, String> {
    BTreeMap::from([("prtwin.dev/storage".to_string(), "zfs".to_string())])
}

#[derive(Debug, Clone, Deserialize)]
pub struct Resources {
    pub pg_cpu: f64,
    pub pg_mem_mb: u64,
    pub app_cpu: f64,
    pub app_mem_mb: u64,
}
impl Default for Resources {
    fn default() -> Self {
        Self { pg_cpu: 1.0, pg_mem_mb: 1024, app_cpu: 0.5, app_mem_mb: 512 }
    }
}
impl Resources {
    pub fn cpu(&self) -> f64 {
        self.pg_cpu + self.app_cpu
    }
    pub fn mem_gb(&self) -> f64 {
        (self.pg_mem_mb + self.app_mem_mb) as f64 / 1024.0
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Lifecycle {
    /// Suspend (stop compute, keep the clone) after this much inactivity.
    pub idle_suspend_secs: u64,
    /// Destroy an environment nobody has touched for this long, even if the PR is still open.
    pub abandon_after_secs: u64,
    pub reaper_interval_secs: u64,
}
impl Default for Lifecycle {
    fn default() -> Self {
        Self { idle_suspend_secs: 900, abandon_after_secs: 3 * 24 * 3600, reaper_interval_secs: 30 }
    }
}

/// Unit prices used by the cost meter. Defaults are on demand list prices for a managed
/// Kubernetes pod (per vCPU hour, per GiB hour) and SSD block storage (per GiB hour).
#[derive(Debug, Clone, Deserialize)]
pub struct Pricing {
    pub vcpu_hour: f64,
    pub gib_hour: f64,
    pub storage_gib_hour: f64,
}
impl Default for Pricing {
    fn default() -> Self {
        Self { vcpu_hour: 0.0445, gib_hour: 0.0049225, storage_gib_hour: 0.17 / 730.0 }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GithubConfig {
    /// Defaults to https://api.github.com
    pub api_url: Option<String>,
    /// Env var holding a token with statuses:write and pull_requests:write.
    pub token_env: Option<String>,
    /// Env var holding the webhook secret.
    pub webhook_secret_env: Option<String>,
    /// Run a replay automatically on every PR push.
    #[serde(default)]
    pub auto_replay: bool,
    /// Dashboard URL linked from PR comments.
    pub dashboard_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReplayConfig {
    pub max_requests: usize,
    pub warmup: usize,
    pub p95_regression_pct: f64,
    pub min_abs_ms: f64,
    pub min_samples: usize,
    #[serde(default)]
    pub ignore_json_paths: Vec<String>,
}
impl Default for ReplayConfig {
    fn default() -> Self {
        Self { max_requests: 20000, warmup: 200, p95_regression_pct: 10.0, min_abs_ms: 1.0, min_samples: 30, ignore_json_paths: vec![] }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RepoConfig {
    /// Local git checkout the builder reads commits from.
    pub git: PathBuf,
    /// Service name: OTel service.name and the Redis Stream key suffix.
    pub service: String,
    /// Database name inside the golden snapshot.
    pub database: String,
    /// Subset and scrub config used to build this repo's golden snapshot.
    pub subset_config: PathBuf,
    /// Production source to slice from.
    pub source_db_url: String,
    /// When set, CI pushes `<registry>/<service>:<sha12>` and PRTwin references it instead of
    /// building locally (the Kubernetes setup).
    #[serde(default)]
    pub image_registry: Option<String>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Config = toml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
        if cfg.state_dir.is_relative() {
            cfg.state_dir = std::env::current_dir()?.join(&cfg.state_dir);
        }
        if cfg.python.bin_dir.is_relative() {
            cfg.python.bin_dir = std::env::current_dir()?.join(&cfg.python.bin_dir);
        }
        for r in cfg.repos.values_mut() {
            if r.git.is_relative() {
                r.git = std::env::current_dir()?.join(&r.git);
            }
        }
        Ok(cfg)
    }

    pub fn resources(&self) -> &Resources {
        match &self.runtime {
            RuntimeConfig::Docker { resources, .. } | RuntimeConfig::Kubernetes { resources, .. } => resources,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_configs_parse() {
        for raw in [include_str!("../../../config/prtwin.toml"), include_str!("../../../config/prtwin.k8s.toml")] {
            let cfg: Config = toml::from_str(raw).unwrap();
            assert!(cfg.repos.contains_key("acme/shop"));
        }
        let k8s: Config = toml::from_str(include_str!("../../../config/prtwin.k8s.toml")).unwrap();
        assert!(matches!(k8s.storage, StorageConfig::Zfs { .. }));
        assert!(matches!(k8s.runtime, RuntimeConfig::Kubernetes { .. }));
        assert_eq!(k8s.repos["acme/shop"].image_registry.as_deref(), Some("ghcr.io/acme"));
    }
}
