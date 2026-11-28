//! Builds the app under test at a given commit into a container image, cached by commit.

use crate::config::RepoConfig;
use crate::util::run;
use anyhow::{Context, Result};
use std::path::Path;
use tokio::sync::Mutex;

static BUILD_LOCK: Mutex<()> = Mutex::const_new(());

pub fn image_name(repo: &RepoConfig, sha: &str) -> String {
    let reg = repo.image_registry.as_deref().unwrap_or("prtwin");
    format!("{reg}/{}:{}", repo.service, &sha[..sha.len().min(12)])
}

pub async fn resolve(repo: &RepoConfig, rev: &str) -> Result<String> {
    run("git", &["-C", &repo.git.to_string_lossy(), "rev-parse", &format!("{rev}^{{commit}}")]).await
}

/// `pip` is the Python plane's pip, used to vendor dependencies of Python apps under test.
pub async fn ensure_image(repo: &RepoConfig, sha: &str, work: &Path, pip: &str) -> Result<String> {
    let image = image_name(repo, sha);
    if repo.image_registry.is_some() {
        return Ok(image);
    }
    let _guard = BUILD_LOCK.lock().await;
    if run("docker", &["image", "inspect", &image]).await.is_ok() {
        return Ok(image);
    }
    let dir = work.join(format!("build-{}-{}", repo.service, &sha[..12.min(sha.len())]));
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::create_dir_all(&dir).await?;
    let d = dir.to_string_lossy().to_string();
    // Export the tree at the exact commit, no working copy state leaks in.
    let archive = dir.join("src.tar");
    run("git", &["-C", &repo.git.to_string_lossy(), "archive", "--format=tar", "-o", &archive.to_string_lossy(), sha]).await?;
    run("tar", &["-xf", &archive.to_string_lossy(), "-C", &d]).await?;
    tokio::fs::remove_file(&archive).await.ok();
    if dir.join("package-lock.json").exists() {
        run("npm", &["ci", "--omit=dev", "--no-audit", "--no-fund", "--prefer-offline", "--prefix", &d])
            .await
            .context("installing dependencies")?;
    }
    if dir.join("requirements.txt").exists() {
        let req = dir.join("requirements.txt");
        let vendor = dir.join("vendor");
        run(pip, &["install", "--quiet", "--disable-pip-version-check", "--target", &vendor.to_string_lossy(), "-r", &req.to_string_lossy()])
            .await
            .context("vendoring Python dependencies")?;
    }
    // Use the cached base image when present, and ride out registry rate limits instead of failing the PR.
    let mut attempt = 0;
    loop {
        match run("docker", &["build", "-q", "--pull=false", "-t", &image, &d]).await {
            Ok(_) => break,
            Err(e) if attempt < 4 && { let m = e.to_string(); m.contains("429") || m.contains("oo many requests") || m.contains("timeout") } => {
                attempt += 1;
                tracing::warn!(attempt, "image build hit a transient registry error, retrying");
                tokio::time::sleep(std::time::Duration::from_secs(5 * attempt)).await;
            }
            Err(e) => return Err(e).context("building image"),
        }
    }
    tokio::fs::remove_dir_all(&dir).await.ok();
    Ok(image)
}
