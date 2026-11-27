//! Golden snapshot build: a throwaway Postgres runs on a fresh snapshot directory, the subsetter
//! fills it with a sanitized slice of production, Postgres shuts down cleanly, and the directory
//! is sealed as the new copy on write base. If any scrub gate fails, the snapshot is discarded.

use crate::config::{Config, RepoConfig};
use crate::db::Db;
use crate::storage::SnapshotStore;
use crate::util::{pg_ready, run, wait_until};
use anyhow::{bail, Context, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub async fn build(cfg: &Config, db: &Db, store: &Arc<dyn SnapshotStore>, repo_name: &str, pg_image: &str) -> Result<String> {
    let repo: &RepoConfig = cfg.repos.get(repo_name).with_context(|| format!("unknown repo {repo_name}"))?;
    let started = Instant::now();
    let name = format!("{}-{}", repo.service, chrono::Utc::now().format("%Y%m%d%H%M%S"));
    let dir = store.begin_snapshot(&name).await?;
    let container = format!("prtwin-snapbuild-{name}");
    let result: Result<serde_json::Value> = async {
        run(
            "docker",
            &[
                "run", "-d", "--name", &container, "-v", &format!("{}:/var/lib/postgresql/data", dir.display()),
                "-e", "POSTGRES_PASSWORD=prtwin", "-e", &format!("POSTGRES_DB={}", repo.database), "-p", "127.0.0.1::5432",
                pg_image, "-c", "fsync=off", "-c", "full_page_writes=off", "-c", "max_wal_size=4GB",
            ],
        )
        .await?;
        let port = run("docker", &["port", &container, "5432"]).await?;
        let port = port.lines().next().unwrap_or_default().rsplit(':').next().unwrap_or_default().to_string();
        let url = format!("postgres://postgres:prtwin@127.0.0.1:{port}/{}", repo.database);
        // The entrypoint's init time server listens on a unix socket only, so TCP readiness means the real server.
        wait_until(Duration::from_secs(120), Duration::from_millis(200), "snapshot postgres", || pg_ready(&url)).await?;
        // The Python data plane does subset + scrub + verify; stdout is its JSON report, nonzero means rejected.
        let out = tokio::process::Command::new(cfg.python.bin("prtwin-subset"))
            .args(["--source", &repo.source_db_url, "--target", &url, "--config", &repo.subset_config.to_string_lossy()])
            .output()
            .await
            .context("spawning prtwin-subset (is the Python plane installed?)")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("prtwin-subset rejected the slice: {}", err.lines().last().unwrap_or_default());
        }
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).context("parsing prtwin-subset report")?;
        // Clean shutdown writes a final checkpoint, so clones start without crash recovery.
        run("docker", &["exec", &container, "psql", "-U", "postgres", "-c", "CHECKPOINT"]).await?;
        run("docker", &["stop", "-t", "60", &container]).await?;
        Ok(report)
    }
    .await;
    run("docker", &["rm", "-f", &container]).await.ok();
    let report = match result {
        Ok(r) => r,
        Err(e) => {
            store.abort_snapshot(&name).await.ok();
            bail!("snapshot build failed, nothing published: {e:#}");
        }
    };
    store.commit_snapshot(&name).await?;
    let ms = started.elapsed().as_millis() as i64;
    db.get()
        .await?
        .execute(
            "INSERT INTO snapshots (name, repo, backend, build_ms, report) VALUES ($1, $2, $3, $4, $5)",
            &[&name, &repo_name, &store.backend(), &ms, &report],
        )
        .await?;
    Ok(name)
}
