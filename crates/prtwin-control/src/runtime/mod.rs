//! Where environment compute runs. Each environment is a Postgres instance on its clone plus
//! the app under test built at the PR's commit.

use anyhow::Result;
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::Arc;

mod docker;
#[cfg(feature = "k8s")]
mod kube;

pub use docker::DockerRuntime;

#[derive(Debug, Clone)]
pub struct EnvSpec {
    pub id: String,
    pub pg_data: PathBuf,
    pub database: String,
    pub app_image: String,
    /// Record traffic from this env into the OTLP ingest (used for the recording environment only).
    pub record: bool,
    pub service: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Endpoints {
    /// URL the control plane uses to reach the app.
    pub app_url: String,
    /// Postgres URL reachable from the control plane.
    pub db_url: String,
}

#[async_trait]
pub trait Runtime: Send + Sync {
    fn kind(&self) -> &'static str;
    /// Start Postgres on the clone and wait until it accepts queries. Returns the db URL.
    async fn start_db(&self, spec: &EnvSpec) -> Result<String>;
    /// Start the app against the running db and wait until healthy.
    async fn start_app(&self, spec: &EnvSpec) -> Result<Endpoints>;
    /// Stop compute but keep the clone, so resume is a restart, not a rebuild.
    async fn suspend(&self, id: &str) -> Result<()>;
    async fn resume(&self, spec: &EnvSpec) -> Result<Endpoints>;
    async fn destroy(&self, id: &str) -> Result<()>;
    /// Environment ids the runtime knows about (for orphan collection after a crash).
    async fn list(&self) -> Result<Vec<String>>;
}

pub fn from_config(cfg: &crate::config::Config) -> Result<Arc<dyn Runtime>> {
    Ok(match &cfg.runtime {
        crate::config::RuntimeConfig::Docker { network, pg_image, resources } => Arc::new(DockerRuntime::new(
            network.clone(),
            pg_image.clone(),
            resources.clone(),
            cfg.otlp_endpoint_for_envs.clone(),
        )),
        #[cfg(feature = "k8s")]
        crate::config::RuntimeConfig::Kubernetes { pg_image, storage_node_selector, resources } => Arc::new(kube::KubeRuntime::new(
            pg_image.clone(),
            storage_node_selector.clone(),
            resources.clone(),
            cfg.otlp_endpoint_for_envs.clone(),
        )),
        #[cfg(not(feature = "k8s"))]
        crate::config::RuntimeConfig::Kubernetes { .. } => anyhow::bail!("built without the k8s feature"),
    })
}
