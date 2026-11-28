//! GitHub webhooks in: verified signatures, PR lifecycle drives environments and replay runs.
//! (Statuses and PR comments are posted by the Python replay worker.)

use crate::envs::Shared;
use anyhow::{bail, Result};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

pub fn verify_signature(secret: &str, body: &[u8], header: Option<&str>) -> Result<()> {
    let Some(sig) = header.and_then(|h| h.strip_prefix("sha256=")) else { bail!("missing X-Hub-Signature-256") };
    let expected = hex::decode(sig)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(body);
    mac.verify_slice(&expected).map_err(|_| anyhow::anyhow!("bad webhook signature"))
}

/// Handle a `pull_request` event. Returns a short description of what was done.
pub async fn on_pull_request(app: &Shared, ev: &Value) -> Result<String> {
    let action = ev["action"].as_str().unwrap_or_default();
    let repo = ev["repository"]["full_name"].as_str().unwrap_or_default().to_string();
    let pr = ev["number"].as_i64().unwrap_or(0) as i32;
    let head = ev["pull_request"]["head"]["sha"].as_str().unwrap_or_default().to_string();
    let base = ev["pull_request"]["base"]["sha"].as_str().unwrap_or_default().to_string();
    let title = ev["pull_request"]["title"].as_str().unwrap_or_default().to_string();
    if !app.cfg.repos.contains_key(&repo) {
        return Ok(format!("ignored: repo {repo} is not configured"));
    }
    let c = app.db.get().await?;
    match action {
        "opened" | "reopened" | "synchronize" => {
            c.execute(
                "INSERT INTO prs (repo, pr, state, head_sha, base_sha, title, updated_at) VALUES ($1, $2, 'open', $3, $4, $5, now())
                 ON CONFLICT (repo, pr) DO UPDATE SET state = 'open', head_sha = $3, base_sha = $4, title = $5, updated_at = now(), closed_at = NULL",
                &[&repo, &pr, &head, &base, &title],
            )
            .await?;
            let a = app.clone();
            let (r2, h2) = (repo.clone(), head.clone());
            tokio::spawn(async move {
                if let Err(e) = a.create_env(&r2, pr, &h2, crate::envs::ROLE_PREVIEW).await {
                    tracing::warn!("preview env for {r2}#{pr}: {e:#}");
                }
            });
            let mut msg = format!("{action}: preview env provisioning for {repo}#{pr} at {}", &head[..head.len().min(12)]);
            if app.cfg.github.auto_replay {
                let run = crate::runs::start(app, &repo, pr, &base, &head).await?;
                msg.push_str(&format!("; replay run {run} queued"));
            }
            Ok(msg)
        }
        "closed" => {
            c.execute(
                "INSERT INTO prs (repo, pr, state, closed_at) VALUES ($1, $2, 'closed', now())
                 ON CONFLICT (repo, pr) DO UPDATE SET state = 'closed', closed_at = now(), updated_at = now()",
                &[&repo, &pr],
            )
            .await?;
            let mut n = 0;
            for e in crate::db::list_envs(&app.db, false).await? {
                if e.repo == repo && e.pr == pr {
                    app.destroy_env(&e.id, "pr_closed").await.ok();
                    n += 1;
                }
            }
            Ok(format!("closed: destroyed {n} env(s) for {repo}#{pr}"))
        }
        other => Ok(format!("ignored action {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_round_trip() {
        let mut mac = Hmac::<Sha256>::new_from_slice(b"s3cret").unwrap();
        mac.update(b"{}");
        let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        assert!(verify_signature("s3cret", b"{}", Some(&sig)).is_ok());
        assert!(verify_signature("other", b"{}", Some(&sig)).is_err());
        assert!(verify_signature("s3cret", b"{ }", Some(&sig)).is_err());
        assert!(verify_signature("s3cret", b"{}", None).is_err());
    }
}
