use super::SnapshotStore;
use crate::util::run;
use anyhow::{bail, Result};
use async_trait::async_trait;
use std::path::PathBuf;

/// Layout under `dataset` (for example `tank/prtwin`):
///   <dataset>/golden/<name>        built in place, then `@sealed` snapshot + readonly=on
///   <dataset>/envs/<id>            `zfs clone <dataset>/golden/<name>@sealed`
pub struct ZfsStore {
    dataset: String,
    zfs: String,
}

impl ZfsStore {
    pub fn new(dataset: String, zfs: String) -> Self {
        Self { dataset, zfs }
    }

    async fn zfs(&self, args: &[&str]) -> Result<String> {
        run(&self.zfs, args).await
    }

    async fn mountpoint(&self, ds: &str) -> Result<PathBuf> {
        Ok(PathBuf::from(self.zfs(&["get", "-H", "-o", "value", "mountpoint", ds]).await?))
    }
}

fn valid(name: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("invalid name {name:?}");
    }
    Ok(())
}

#[async_trait]
impl SnapshotStore for ZfsStore {
    fn backend(&self) -> &'static str {
        "zfs"
    }

    async fn begin_snapshot(&self, name: &str) -> Result<PathBuf> {
        valid(name)?;
        let ds = format!("{}/golden/{name}", self.dataset);
        // recordsize matches the Postgres page size; lz4 is nearly free and shrinks heap pages a lot.
        self.zfs(&["create", "-p", "-o", "recordsize=8k", "-o", "compression=lz4", &ds]).await?;
        self.mountpoint(&ds).await
    }

    async fn commit_snapshot(&self, name: &str) -> Result<()> {
        let ds = format!("{}/golden/{name}", self.dataset);
        self.zfs(&["snapshot", &format!("{ds}@sealed")]).await?;
        self.zfs(&["set", "readonly=on", &ds]).await?;
        Ok(())
    }

    async fn abort_snapshot(&self, name: &str) -> Result<()> {
        valid(name)?;
        let _ = self.zfs(&["destroy", "-r", &format!("{}/golden/{name}", self.dataset)]).await;
        Ok(())
    }

    async fn latest_snapshot(&self) -> Result<Option<String>> {
        let out = self
            .zfs(&["list", "-H", "-t", "snapshot", "-o", "name", "-s", "creation", "-r", &format!("{}/golden", self.dataset)])
            .await
            .unwrap_or_default();
        Ok(out
            .lines()
            .filter(|l| l.ends_with("@sealed"))
            .last()
            .and_then(|l| l.trim_end_matches("@sealed").rsplit('/').next())
            .map(str::to_string))
    }

    async fn clone_snapshot(&self, snapshot: &str, id: &str) -> Result<PathBuf> {
        valid(snapshot)?;
        valid(id)?;
        let src = format!("{}/golden/{snapshot}@sealed", self.dataset);
        let ds = format!("{}/envs/{id}", self.dataset);
        self.zfs(&["create", "-p", &format!("{}/envs", self.dataset)]).await.ok();
        self.zfs(&["clone", "-o", "readonly=off", &src, &ds]).await?;
        self.mountpoint(&ds).await
    }

    async fn destroy_clone(&self, id: &str) -> Result<()> {
        valid(id)?;
        let ds = format!("{}/envs/{id}", self.dataset);
        if self.zfs(&["list", "-H", "-o", "name", &ds]).await.is_ok() {
            self.zfs(&["destroy", "-r", &ds]).await?;
        }
        Ok(())
    }

    async fn clone_bytes(&self, id: &str) -> Result<u64> {
        let v = self.zfs(&["get", "-Hp", "-o", "value", "written", &format!("{}/envs/{id}", self.dataset)]).await?;
        Ok(v.parse().unwrap_or(0))
    }

    async fn list_clones(&self) -> Result<Vec<String>> {
        let root = format!("{}/envs", self.dataset);
        let out = self.zfs(&["list", "-H", "-o", "name", "-d", "1", &root]).await.unwrap_or_default();
        Ok(out.lines().filter(|l| *l != root).filter_map(|l| l.rsplit('/').next()).map(str::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// No ZFS kernel module in CI, so drive the store against a shim that logs argv and
    /// answers the read only queries the way `zfs` does.
    fn shim(dir: &std::path::Path) -> (String, PathBuf) {
        let log = dir.join("argv.log");
        let bin = dir.join("zfs");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho \"$*\" >> {log}\ncase \"$1 $2\" in\n  'get -H') echo /tank/prtwin/x ;;\n  'get -Hp') echo 4096 ;;\n  'list -H')\n    case \"$*\" in *snapshot*) printf 'tank/prtwin/golden/a@sealed\\ntank/prtwin/golden/b@sealed\\n' ;; *-d*) printf 'tank/prtwin/envs\\ntank/prtwin/envs/e1\\n' ;; esac ;;\nesac\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin.to_string_lossy().to_string(), log)
    }

    #[tokio::test]
    async fn issues_the_expected_zfs_commands() {
        let dir = std::env::temp_dir().join(format!("prtwin-zfs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (bin, log) = shim(&dir);
        let z = ZfsStore::new("tank/prtwin".into(), bin);
        z.begin_snapshot("shop-1").await.unwrap();
        z.commit_snapshot("shop-1").await.unwrap();
        assert_eq!(z.latest_snapshot().await.unwrap().as_deref(), Some("b"));
        assert_eq!(z.clone_snapshot("shop-1", "env1").await.unwrap(), PathBuf::from("/tank/prtwin/x"));
        assert_eq!(z.clone_bytes("env1").await.unwrap(), 4096);
        assert_eq!(z.list_clones().await.unwrap(), vec!["e1".to_string()]);
        z.destroy_clone("env1").await.unwrap();
        assert!(z.clone_snapshot("x; rm -rf /", "env2").await.is_err());
        let calls = std::fs::read_to_string(&log).unwrap();
        for expected in [
            "create -p -o recordsize=8k -o compression=lz4 tank/prtwin/golden/shop-1",
            "snapshot tank/prtwin/golden/shop-1@sealed",
            "set readonly=on tank/prtwin/golden/shop-1",
            "clone -o readonly=off tank/prtwin/golden/shop-1@sealed tank/prtwin/envs/env1",
            "get -Hp -o value written tank/prtwin/envs/env1",
            "destroy -r tank/prtwin/envs/env1",
        ] {
            assert!(calls.lines().any(|l| l == expected), "missing `{expected}` in:\n{calls}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
