use super::SnapshotStore;
use crate::util::run;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Layout:
///   <root>/snapshots/<name>/            sealed golden PGDATA (lower layer)
///   <root>/snapshots/LATEST             name of the newest sealed snapshot
///   <root>/clones/<id>/{upper,work,pgdata}   pgdata is the overlay mount
pub struct OverlayStore {
    root: PathBuf,
}

impl OverlayStore {
    pub fn new(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root.join("snapshots"))?;
        std::fs::create_dir_all(root.join("clones"))?;
        Ok(Self { root })
    }

    fn snap(&self, name: &str) -> PathBuf {
        self.root.join("snapshots").join(name)
    }

    fn clone_dir(&self, id: &str) -> PathBuf {
        self.root.join("clones").join(id)
    }
}

fn valid(name: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("invalid name {name:?}");
    }
    Ok(())
}

async fn is_mounted(path: &Path) -> bool {
    let mounts = tokio::fs::read_to_string("/proc/self/mounts").await.unwrap_or_default();
    let p = path.to_string_lossy();
    mounts.lines().any(|l| l.split_whitespace().nth(1) == Some(&p))
}

fn dir_bytes(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&p) else { continue };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                stack.push(e.path());
            } else {
                // Allocated blocks, not apparent size.
                total += md.blocks() * 512;
            }
        }
    }
    total
}

#[async_trait]
impl SnapshotStore for OverlayStore {
    fn backend(&self) -> &'static str {
        "overlay"
    }

    async fn begin_snapshot(&self, name: &str) -> Result<PathBuf> {
        valid(name)?;
        let dir = self.snap(name);
        if dir.exists() {
            bail!("snapshot {name} already exists");
        }
        tokio::fs::create_dir_all(&dir).await?;
        Ok(dir)
    }

    async fn commit_snapshot(&self, name: &str) -> Result<()> {
        let dir = self.snap(name);
        if !dir.join("PG_VERSION").exists() {
            bail!("snapshot {name} does not contain a Postgres data directory");
        }
        // The lower layer must never change underneath live clones.
        tokio::fs::write(dir.join(".prtwin-sealed"), b"sealed\n").await.ok();
        let tmp = self.root.join("snapshots").join(".LATEST.tmp");
        tokio::fs::write(&tmp, name).await?;
        tokio::fs::rename(&tmp, self.root.join("snapshots").join("LATEST")).await?;
        Ok(())
    }

    async fn abort_snapshot(&self, name: &str) -> Result<()> {
        valid(name)?;
        let _ = tokio::fs::remove_dir_all(self.snap(name)).await;
        Ok(())
    }

    async fn latest_snapshot(&self) -> Result<Option<String>> {
        match tokio::fs::read_to_string(self.root.join("snapshots").join("LATEST")).await {
            Ok(s) => Ok(Some(s.trim().to_string())),
            Err(_) => Ok(None),
        }
    }

    async fn clone_snapshot(&self, snapshot: &str, id: &str) -> Result<PathBuf> {
        valid(snapshot)?;
        valid(id)?;
        let lower = self.snap(snapshot);
        if !lower.join(".prtwin-sealed").exists() {
            bail!("snapshot {snapshot} is not sealed");
        }
        let dir = self.clone_dir(id);
        let (upper, work, merged) = (dir.join("upper"), dir.join("work"), dir.join("pgdata"));
        for d in [&upper, &work, &merged] {
            tokio::fs::create_dir_all(d).await?;
        }
        // The merged root takes the upper dir's owner and mode, and Postgres insists on 0700 owned by itself.
        let md = std::fs::metadata(&lower)?;
        chown(&upper, Some(md.uid()), Some(md.gid()))?;
        std::fs::set_permissions(&upper, std::fs::Permissions::from_mode(md.mode() & 0o7777))?;
        let opts = format!("lowerdir={},upperdir={},workdir={}", lower.display(), upper.display(), work.display());
        run("mount", &["-t", "overlay", "overlay", "-o", &opts, &merged.to_string_lossy()])
            .await
            .context("mounting overlay clone")?;
        Ok(merged)
    }

    async fn destroy_clone(&self, id: &str) -> Result<()> {
        valid(id)?;
        let dir = self.clone_dir(id);
        let merged = dir.join("pgdata");
        if is_mounted(&merged).await {
            run("umount", &[&merged.to_string_lossy()]).await?;
        }
        if dir.exists() {
            tokio::fs::remove_dir_all(&dir).await?;
        }
        Ok(())
    }

    async fn clone_bytes(&self, id: &str) -> Result<u64> {
        let upper = self.clone_dir(id).join("upper");
        Ok(tokio::task::spawn_blocking(move || dir_bytes(&upper)).await?)
    }

    async fn list_clones(&self) -> Result<Vec<String>> {
        let mut out = vec![];
        let mut rd = tokio::fs::read_dir(self.root.join("clones")).await?;
        while let Some(e) = rd.next_entry().await? {
            out.push(e.file_name().to_string_lossy().to_string());
        }
        Ok(out)
    }
}
