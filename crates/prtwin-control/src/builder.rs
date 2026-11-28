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
    // The classic builder uses a locally cached base image without asking the registry, so PR
    // builds keep working through Docker Hub rate limits. The Dockerfile is plain COPYs, so
    // nothing BuildKit specific is lost. Transient registry errors (first pull) are retried.
    let mut attempt = 0;
    loop {
        let out = tokio::process::Command::new("docker")
            .args(["build", "-q", "-t", &image, &d])
            .env("DOCKER_BUILDKIT", "0")
            .output()
            .await
            .context("spawning docker build")?;
        if out.status.success() {
            break;
        }
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        if attempt < 4 && (err.contains("429") || err.contains("oo many requests") || err.contains("timeout")) {
            attempt += 1;
            tracing::warn!(attempt, "image build hit a transient registry error, retrying");
            tokio::time::sleep(std::time::Duration::from_secs(5 * attempt)).await;
            continue;
        }
        anyhow::bail!("building image {image}: {}", err.trim());
    }
    tokio::fs::remove_dir_all(&dir).await.ok();
    Ok(image)
}
