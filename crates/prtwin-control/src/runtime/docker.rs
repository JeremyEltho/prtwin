use super::{Endpoints, EnvSpec, Runtime};
use crate::config::Resources;
use crate::util::{http_ok, pg_ready, run, wait_until};
use anyhow::{Context, Result};
use async_trait::async_trait;
use std::time::Duration;

pub struct DockerRuntime {
    network: String,
    pg_image: String,
    res: Resources,
    otlp_endpoint: String,
    http: reqwest::Client,
}

const PG_PASSWORD: &str = "prtwin";

impl DockerRuntime {
    pub fn new(network: String, pg_image: String, res: Resources, otlp_endpoint: String) -> Self {
        Self { network, pg_image, res, otlp_endpoint, http: reqwest::Client::new() }
    }

    fn pg(id: &str) -> String {
        format!("prtwin-{id}-pg")
    }
    fn app(id: &str) -> String {
        format!("prtwin-{id}-app")
    }

    async fn ensure_network(&self) -> Result<()> {
        if run("docker", &["network", "inspect", &self.network]).await.is_err() {
            run("docker", &["network", "create", &self.network]).await.ok();
        }
        Ok(())
    }

    async fn host_port(container: &str, port: &str) -> Result<String> {
        let out = run("docker", &["port", container, port]).await?;
        let first = out.lines().next().context("no published port")?;
        Ok(first.rsplit(':').next().unwrap_or_default().to_string())
    }

    async fn endpoints(&self, spec: &EnvSpec) -> Result<Endpoints> {
        let pg = Self::host_port(&Self::pg(&spec.id), "5432").await?;
        let app = Self::host_port(&Self::app(&spec.id), "3000").await?;
        Ok(Endpoints {
            app_url: format!("http://127.0.0.1:{app}"),
            db_url: format!("postgres://postgres:{PG_PASSWORD}@127.0.0.1:{pg}/{}", spec.database),
        })
    }

    async fn wait_db(&self, spec: &EnvSpec) -> Result<String> {
        let port = Self::host_port(&Self::pg(&spec.id), "5432").await?;
        let url = format!("postgres://postgres:{PG_PASSWORD}@127.0.0.1:{port}/{}", spec.database);
        wait_until(Duration::from_secs(60), Duration::from_millis(25), "postgres", || pg_ready(&url)).await?;
        Ok(url)
    }

    async fn wait_app(&self, spec: &EnvSpec) -> Result<Endpoints> {
        let ep = self.endpoints(spec).await?;
        let health = format!("{}/healthz", ep.app_url);
        wait_until(Duration::from_secs(60), Duration::from_millis(50), "app health", || http_ok(&self.http, &health)).await?;
        Ok(ep)
    }
}

#[async_trait]
impl Runtime for DockerRuntime {
    fn kind(&self) -> &'static str {
        "docker"
    }

    async fn start_db(&self, spec: &EnvSpec) -> Result<String> {
        self.ensure_network().await?;
        let name = Self::pg(&spec.id);
        let mount = format!("{}:/var/lib/postgresql/data", spec.pg_data.display());
        let cpus = self.res.pg_cpu.to_string();
        let mem = format!("{}m", self.res.pg_mem_mb);
        let label = format!("prtwin.env={}", spec.id);
        run(
            "docker",
            &[
                "run", "-d", "--name", &name, "--network", &self.network, "--network-alias", &name, "--label", &label,
                "--cpus", &cpus, "--memory", &mem, "-v", &mount, "-e", &format!("POSTGRES_PASSWORD={PG_PASSWORD}"),
                "-p", "127.0.0.1::5432", "--stop-timeout", "10", &self.pg_image,
                "-c", "shared_buffers=128MB", "-c", "synchronous_commit=off", "-c", "max_connections=40",
            ],
        )
        .await?;
        self.wait_db(spec).await
    }

    async fn start_app(&self, spec: &EnvSpec) -> Result<Endpoints> {
        let name = Self::app(&spec.id);
        let cpus = self.res.app_cpu.to_string();
        let mem = format!("{}m", self.res.app_mem_mb);
        let label = format!("prtwin.env={}", spec.id);
        let db = format!("DATABASE_URL=postgres://postgres:{PG_PASSWORD}@{}:5432/{}", Self::pg(&spec.id), spec.database);
        let svc = format!("OTEL_SERVICE_NAME={}", spec.service);
        let otel = format!("OTEL_EXPORTER_OTLP_ENDPOINT={}", self.otlp_endpoint);
        let mut args = vec![
            "run", "-d", "--name", &name, "--network", &self.network, "--label", &label, "--cpus", &cpus, "--memory", &mem,
            "--add-host", "host.docker.internal:host-gateway", "-e", &db, "-e", &svc, "-e", "PRTWIN_DETERMINISTIC=1",
            "-p", "127.0.0.1::3000",
        ];
        if spec.record {
            args.extend(["-e", "PRTWIN_RECORD=1", "-e", &otel]);
        }
        args.push(&spec.app_image);
        run("docker", &args).await?;
        self.wait_app(spec).await
    }

    async fn suspend(&self, id: &str) -> Result<()> {
        // App first so nothing is mid transaction when Postgres does its clean shutdown checkpoint.
        run("docker", &["stop", &Self::app(id)]).await.ok();
        run("docker", &["stop", &Self::pg(id)]).await?;
        Ok(())
    }

    async fn resume(&self, spec: &EnvSpec) -> Result<Endpoints> {
        run("docker", &["start", &Self::pg(&spec.id)]).await?;
        self.wait_db(spec).await?;
        run("docker", &["start", &Self::app(&spec.id)]).await?;
        self.wait_app(spec).await
    }

    async fn destroy(&self, id: &str) -> Result<()> {
        run("docker", &["rm", "-f", "-v", &Self::app(id), &Self::pg(id)]).await.ok();
        Ok(())
    }

    async fn list(&self) -> Result<Vec<String>> {
        let out = run("docker", &["ps", "-a", "--filter", "label=prtwin.env", "--format", "{{.Label \"prtwin.env\"}}"]).await?;
        let mut ids: Vec<String> = out.lines().map(str::to_string).filter(|s| !s.is_empty()).collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }
}
