//! Copy on write snapshot storage for Postgres data directories.
//!
//! A golden snapshot is a cleanly shut down, sanitized PGDATA. Every environment gets a
//! clone of it: the clone shares every block with the snapshot until the environment writes,
//! so creating one costs metadata, not a copy of the database.

use anyhow::Result;
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::Arc;

mod overlay;
mod zfs;

pub use overlay::OverlayStore;
pub use zfs::ZfsStore;

#[async_trait]
pub trait SnapshotStore: Send + Sync {
    fn backend(&self) -> &'static str;
    /// A fresh writable directory to build snapshot `name` in.
    async fn begin_snapshot(&self, name: &str) -> Result<PathBuf>;
    /// Seal snapshot `name`: read only from now on, and the newest one.
    async fn commit_snapshot(&self, name: &str) -> Result<()>;
    /// Throw away a snapshot that failed to build.
    async fn abort_snapshot(&self, name: &str) -> Result<()>;
    async fn latest_snapshot(&self) -> Result<Option<String>>;
    /// Create clone `id` of `snapshot`; returns the path to use as PGDATA.
    async fn clone_snapshot(&self, snapshot: &str, id: &str) -> Result<PathBuf>;
    async fn destroy_clone(&self, id: &str) -> Result<()>;
    /// Bytes the clone has written on top of its snapshot (what it really costs to store).
    async fn clone_bytes(&self, id: &str) -> Result<u64>;
    async fn list_clones(&self) -> Result<Vec<String>>;
}

pub fn from_config(cfg: &crate::config::Config) -> Result<Arc<dyn SnapshotStore>> {
    Ok(match &cfg.storage {
        crate::config::StorageConfig::Overlay {} => Arc::new(OverlayStore::new(cfg.state_dir.join("overlay"))?),
        crate::config::StorageConfig::Zfs { dataset, zfs_bin } => Arc::new(ZfsStore::new(dataset.clone(), zfs_bin.clone())),
    })
}
