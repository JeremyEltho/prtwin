use anyhow::{bail, Context, Result};
use std::time::Duration;
use tokio::process::Command;

/// Run a command, return trimmed stdout, fail with stderr on nonzero exit.
pub async fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .await
        .with_context(|| format!("spawning {program}"))?;
    if !out.status.success() {
        bail!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Poll `check` every `every` until it returns Ok(true) or `timeout` elapses.
pub async fn wait_until<F, Fut>(timeout: Duration, every: Duration, what: &str, mut check: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check().await {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("timed out after {timeout:?} waiting for {what}");
        }
        tokio::time::sleep(every).await;
    }
}

pub async fn pg_ready(url: &str) -> bool {
    match tokio::time::timeout(Duration::from_millis(500), tokio_postgres::connect(url, tokio_postgres::NoTls)).await {
        Ok(Ok((client, conn))) => {
            let h = tokio::spawn(conn);
            let ok = client.simple_query("SELECT 1").await.is_ok();
            drop(client);
            h.abort();
            ok
        }
        _ => false,
    }
}

pub async fn http_ok(client: &reqwest::Client, url: &str) -> bool {
    matches!(client.get(url).timeout(Duration::from_millis(500)).send().await, Ok(r) if r.status().is_success())
}

pub fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}
