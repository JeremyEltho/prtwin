//! Environment lifecycle: provision on a CoW clone, suspend when idle, resume on demand,
//! destroy when the PR closes or nobody comes back. Every transition meters cost first.

use crate::builder;
use crate::config::Config;
use crate::db::{self, Db, Env};
use crate::runtime::{EnvSpec, Runtime};
use crate::storage::SnapshotStore;
use crate::util::short_id;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex;
use tracing::{info, warn};

pub struct App {
    pub cfg: Config,
    pub db: Db,
    pub store: Arc<dyn SnapshotStore>,
    pub runtime: Arc<dyn Runtime>,
    pub http: reqwest::Client,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub run_gate: tokio::sync::Semaphore,
}

pub type Shared = Arc<App>;

pub const ROLE_PREVIEW: &str = "preview";
pub const ROLE_RECORD: &str = "record";
// Replay runs create "base" and "head" envs through the API (see prtwin-replay run).

impl App {
    pub fn new(cfg: Config, db: Db, store: Arc<dyn SnapshotStore>, runtime: Arc<dyn Runtime>) -> Result<Self> {
        Ok(Self {
            cfg,
            db,
            store,
            runtime,
            http: reqwest::Client::builder().no_proxy().build()?,
            locks: Mutex::new(HashMap::new()),
            run_gate: tokio::sync::Semaphore::new(1),
        })
    }

    async fn lock(&self, id: &str) -> Arc<Mutex<()>> {
        self.locks.lock().await.entry(id.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn spec(&self, env: &Env, pg_data: PathBuf) -> Result<EnvSpec> {
        let repo = self.cfg.repos.get(&env.repo).with_context(|| format!("unknown repo {}", env.repo))?;
        Ok(EnvSpec {
            id: env.id.clone(),
            pg_data,
            database: repo.database.clone(),
            app_image: env.app_image.clone(),
            record: env.role == ROLE_RECORD,
            service: repo.service.clone(),
        })
    }

    /// Provision a new environment for `repo` at `rev`. Image builds are cached per commit and
    /// happen before the clock starts; the timings recorded are clone, clone to queryable
    /// Postgres, and clone to healthy app.
    pub async fn create_env(&self, repo_name: &str, pr: i32, rev: &str, role: &str) -> Result<Env> {
        let repo = self.cfg.repos.get(repo_name).with_context(|| format!("unknown repo {repo_name}"))?.clone();
        let sha = builder::resolve(&repo, rev).await?;
        let image = builder::ensure_image(&repo, &sha, &self.cfg.state_dir.join("builds"), &self.cfg.python.bin("pip")).await?;
        let snapshot = self.store.latest_snapshot().await?.context("no golden snapshot yet; run `prtwin snapshot build` first")?;

        if role == ROLE_PREVIEW {
            // One preview env per PR: same commit reuses it, a new push replaces it.
            for e in db::list_envs(&self.db, false).await? {
                if e.repo == repo_name && e.pr == pr && e.role == ROLE_PREVIEW {
                    if e.sha == sha && e.status != "failed" {
                        return Ok(e);
                    }
                    self.destroy_env(&e.id, "superseded").await.ok();
                }
            }
        }

        let id = short_id();
        let res = self.cfg.resources().clone();
        self.db
            .get()
            .await?
            .execute(
                "INSERT INTO envs (id, repo, pr, sha, role, status, snapshot, app_image, vcpu, mem_gib)
                 VALUES ($1, $2, $3, $4, $5, 'provisioning', $6, $7, $8, $9)",
                &[&id, &repo_name, &pr, &sha, &role, &snapshot, &image, &res.cpu(), &res.mem_gb()],
            )
            .await?;
        let lock = self.lock(&id).await;
        let _g = lock.lock().await;

        let t0 = Instant::now();
        let outcome: Result<(i32, i32, i32, crate::runtime::Endpoints)> = async {
            let pg_data = self.store.clone_snapshot(&snapshot, &id).await?;
            let clone_ms = t0.elapsed().as_millis() as i32;
            let env = db::get_env(&self.db, &id).await?.context("env vanished")?;
            let spec = self.spec(&env, pg_data)?;
            self.runtime.start_db(&spec).await?;
            let db_ready_ms = t0.elapsed().as_millis() as i32;
            let ep = self.runtime.start_app(&spec).await?;
            let app_ready_ms = t0.elapsed().as_millis() as i32;
            Ok((clone_ms, db_ready_ms, app_ready_ms, ep))
        }
        .await;

        match outcome {
            Ok((clone_ms, db_ready_ms, app_ready_ms, ep)) => {
                self.db
                    .get()
                    .await?
                    .execute(
                        "UPDATE envs SET status = 'running', app_url = $2, db_url = $3, clone_ms = $4, db_ready_ms = $5,
                                app_ready_ms = $6, running_since = now(), metered_at = now(), last_active_at = now()
                          WHERE id = $1",
                        &[&id, &ep.app_url, &ep.db_url, &clone_ms, &db_ready_ms, &app_ready_ms],
                    )
                    .await?;
                info!(%id, repo = repo_name, pr, role, clone_ms, db_ready_ms, app_ready_ms, "environment running");
                db::get_env(&self.db, &id).await?.context("env vanished")
            }
            Err(e) => {
                warn!(%id, error = %format!("{e:#}"), "provisioning failed");
                self.runtime.destroy(&id).await.ok();
                self.store.destroy_clone(&id).await.ok();
                self.db
                    .get()
                    .await?
                    .execute(
                        "UPDATE envs SET status = 'destroyed', destroyed_at = now(), destroy_reason = 'failed', error = $2 WHERE id = $1",
                        &[&id, &format!("{e:#}")],
                    )
                    .await?;
                Err(e)
            }
        }
    }

    /// Fold elapsed time into running seconds and storage byte seconds, and refresh clone size.
    pub async fn meter(&self, id: &str) -> Result<()> {
        let bytes = self.store.clone_bytes(id).await.unwrap_or(0) as i64;
        self.db
            .get()
            .await?
            .execute(
                "UPDATE envs SET
                   running_seconds = running_seconds + CASE WHEN status = 'running' THEN extract(epoch FROM now() - metered_at)::float8 ELSE 0 END,
                   storage_byte_seconds = storage_byte_seconds + clone_bytes::float8 * extract(epoch FROM now() - metered_at)::float8,
                   clone_bytes = $2, metered_at = now()
                 WHERE id = $1 AND status IN ('running', 'suspended')",
                &[&id, &bytes],
            )
            .await?;
        Ok(())
    }

    pub async fn touch(&self, id: &str) -> Result<()> {
        self.db.get().await?.execute("UPDATE envs SET last_active_at = now() WHERE id = $1", &[&id]).await?;
        Ok(())
    }

    pub async fn suspend_env(&self, id: &str) -> Result<Env> {
        let lock = self.lock(id).await;
        let _g = lock.lock().await;
        let env = db::get_env(&self.db, id).await?.context("no such env")?;
        if env.status != "running" {
            return Ok(env);
        }
        self.meter(id).await?;
        self.runtime.suspend(id).await?;
        self.db
            .get()
            .await?
            .execute("UPDATE envs SET status = 'suspended', suspended_at = now(), running_since = NULL WHERE id = $1", &[&id])
            .await?;
        info!(%id, "suspended");
        db::get_env(&self.db, id).await?.context("env vanished")
    }

    pub async fn resume_env(&self, id: &str) -> Result<Env> {
        let lock = self.lock(id).await;
        let _g = lock.lock().await;
        let env = db::get_env(&self.db, id).await?.context("no such env")?;
        match env.status.as_str() {
            "running" => return Ok(env),
            "suspended" => {}
            s => bail!("cannot resume an env that is {s}"),
        }
        self.meter(id).await?;
        let t0 = Instant::now();
        let ep = self.runtime.resume(&self.spec(&env, PathBuf::new())?).await?;
        let ms = t0.elapsed().as_millis() as i32;
        self.db
            .get()
            .await?
            .execute(
                "UPDATE envs SET status = 'running', app_url = $2, db_url = $3, resume_ms = $4, resumes = resumes + 1,
                        running_since = now(), metered_at = now(), suspended_at = NULL, last_active_at = now()
                  WHERE id = $1",
                &[&id, &ep.app_url, &ep.db_url, &ms],
            )
            .await?;
        info!(%id, resume_ms = ms, "resumed");
        db::get_env(&self.db, id).await?.context("env vanished")
    }

    pub async fn destroy_env(&self, id: &str, reason: &str) -> Result<()> {
        let lock = self.lock(id).await;
        let _g = lock.lock().await;
        let Some(env) = db::get_env(&self.db, id).await? else { return Ok(()) };
        if env.status == "destroyed" {
            return Ok(());
        }
        self.meter(id).await.ok();
        self.runtime.destroy(id).await?;
        self.store.destroy_clone(id).await?;
        self.db
            .get()
            .await?
            .execute(
                "UPDATE envs SET status = 'destroyed', destroyed_at = now(), destroy_reason = $2, running_since = NULL WHERE id = $1",
                &[&id, &reason],
            )
            .await?;
        self.locks.lock().await.remove(id);
        info!(%id, reason, "destroyed");
        Ok(())
    }

    pub fn env_cost(&self, e: &Env) -> EnvCost {
        let p = &self.cfg.pricing;
        let end = e.destroyed_at.unwrap_or_else(chrono::Utc::now);
        let alive_h = ((end - e.created_at).num_milliseconds() as f64 / 3_600_000.0).max(1e-9);
        // Include the not yet metered tail for live envs so the number is current.
        let tail = if e.destroyed_at.is_none() { (chrono::Utc::now() - e.metered_at).num_milliseconds() as f64 / 1000.0 } else { 0.0 };
        let running_s = e.running_seconds + if e.status == "running" { tail } else { 0.0 };
        let storage_bs = e.storage_byte_seconds + e.clone_bytes as f64 * tail;
        let rate = e.vcpu * p.vcpu_hour + e.mem_gib * p.gib_hour;
        let compute = running_s / 3600.0 * rate;
        let storage = storage_bs / 3600.0 / (1u64 << 30) as f64 * p.storage_gib_hour;
        let total = compute + storage;
        EnvCost {
            id: e.id.clone(),
            repo: e.repo.clone(),
            pr: e.pr,
            role: e.role.clone(),
            status: e.status.clone(),
            alive_hours: alive_h,
            running_hours: running_s / 3600.0,
            running_fraction: (running_s / 3600.0 / alive_h).min(1.0),
            compute_usd: compute,
            storage_usd: storage,
            total_usd: total,
            usd_per_hour: total / alive_h,
            always_on_usd_per_hour: rate,
            clone_mib: e.clone_bytes as f64 / (1u64 << 20) as f64,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct EnvCost {
    pub id: String,
    pub repo: String,
    pub pr: i32,
    pub role: String,
    pub status: String,
    pub alive_hours: f64,
    pub running_hours: f64,
    pub running_fraction: f64,
    pub compute_usd: f64,
    pub storage_usd: f64,
    pub total_usd: f64,
    /// Effective cost per wall clock hour of the env's life (what auto suspend buys you).
    pub usd_per_hour: f64,
    /// What it would cost per hour if it never suspended.
    pub always_on_usd_per_hour: f64,
    pub clone_mib: f64,
}
