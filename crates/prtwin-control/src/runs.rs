//! Replay runs. The control plane owns the run record and the environments; the Python replay
//! worker (`prtwin-replay run`) does the replay, the diff and the GitHub report, calling back
//! into this API to create and destroy envs and to post progress and the result.

use crate::envs::Shared;
use crate::util::short_id;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;
use tracing::{info, warn};

pub async fn start(app: &Shared, repo: &str, pr: i32, base: &str, head: &str) -> Result<String> {
    let rc = app.cfg.repos.get(repo).context("unknown repo")?;
    let base_sha = crate::builder::resolve(rc, base).await?;
    let head_sha = crate::builder::resolve(rc, head).await?;
    let id = short_id();
    app.db
        .get()
        .await?
        .execute(
            "INSERT INTO runs (id, repo, pr, base_sha, head_sha, status) VALUES ($1, $2, $3, $4, $5, 'queued')",
            &[&id, &repo, &pr, &base_sha, &head_sha],
        )
        .await?;
    let a = app.clone();
    let (rid, service) = (id.clone(), rc.service.clone());
    tokio::spawn(async move {
        if let Err(e) = execute(&a, &rid, &service).await {
            warn!(run = %rid, "run failed: {e:#}");
            fail(&a, &rid, &format!("{e:#}")).await;
        }
    });
    Ok(id)
}

async fn fail(app: &Shared, id: &str, error: &str) {
    if let Ok(c) = app.db.get().await {
        c.execute(
            "UPDATE runs SET status = 'failed', error = $2, finished_at = now() WHERE id = $1 AND status NOT IN ('done', 'failed')",
            &[&id, &error],
        )
        .await
        .ok();
    }
}

async fn execute(app: &Shared, id: &str, service: &str) -> Result<()> {
    // One run at a time per control plane, so runs do not skew each other's latency.
    let _permit = app.run_gate.acquire().await?;
    let r = &app.cfg.replay;
    let gh = &app.cfg.github;
    let mut cmd = Command::new(app.cfg.python.bin("prtwin-replay"));
    cmd.args(["--redis", &app.cfg.redis_url, "run", "--run-id", id, "--control-url", &app.cfg.self_url, "--service", service])
        .args(["--max-requests", &r.max_requests.to_string(), "--warmup", &r.warmup.to_string()])
        .args(["--p95-regression-pct", &r.p95_regression_pct.to_string(), "--min-abs-ms", &r.min_abs_ms.to_string()])
        .args(["--min-samples", &r.min_samples.to_string()]);
    for p in &r.ignore_json_paths {
        cmd.args(["--ignore-json-path", p]);
    }
    if let Some(api) = &gh.api_url {
        cmd.args(["--github-api", api]);
    }
    if let Some(t) = &gh.token_env {
        cmd.args(["--github-token-env", t]);
    }
    if let Some(d) = &gh.dashboard_url {
        cmd.args(["--dashboard-url", d]);
    }
    info!(run = %id, "spawning replay worker");
    let out = cmd.output().await.context("spawning prtwin-replay (is the Python plane installed?)")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        fail(app, id, &format!("replay worker exited with {}: {tail}", out.status)).await;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct StatusUpdate {
    pub status: String,
    pub progress: Option<i32>,
    pub total: Option<i32>,
}

pub async fn update_status(app: &Shared, id: &str, u: &StatusUpdate) -> Result<()> {
    let c = app.db.get().await?;
    c.execute("UPDATE runs SET status = $2 WHERE id = $1", &[&id, &u.status]).await?;
    if let (Some(p), Some(t)) = (u.progress, u.total) {
        c.execute("UPDATE runs SET summary = jsonb_build_object('progress', $2::int, 'total', $3::int) WHERE id = $1", &[&id, &p, &t])
            .await?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct RunResult {
    pub verdict: Option<String>,
    pub requests: Option<i32>,
    pub summary: Option<Value>,
    pub report: Option<Value>,
    pub markdown: Option<String>,
    pub github: Option<Value>,
    pub error: Option<String>,
}

pub async fn record_result(app: &Shared, id: &str, r: &RunResult) -> Result<()> {
    let c = app.db.get().await?;
    if let Some(e) = &r.error {
        c.execute("UPDATE runs SET status = 'failed', error = $2, finished_at = now() WHERE id = $1", &[&id, e]).await?;
        return Ok(());
    }
    c.execute(
        "UPDATE runs SET status = 'done', verdict = $2, finished_at = now(), requests = $3, summary = $4, report = $5, markdown = $6, github = $7 WHERE id = $1",
        &[&id, &r.verdict, &r.requests, &r.summary, &r.report, &r.markdown, &r.github],
    )
    .await?;
    info!(run = %id, verdict = ?r.verdict, "run finished");
    Ok(())
}
