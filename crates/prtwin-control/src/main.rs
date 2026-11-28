mod api;
mod builder;
mod config;
mod db;
mod envs;
mod github;
mod reaper;
mod runs;
mod runtime;
mod snapshot;
mod storage;
mod util;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "prtwin", about = "PRTwin control plane")]
struct Cli {
    #[arg(long, short, env = "PRTWIN_CONFIG", default_value = "config/prtwin.toml")]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the API server, OTLP ingest, and the lifecycle reaper.
    Serve,
    /// Build and seal a new golden snapshot for a repo.
    Snapshot {
        #[arg(long)]
        repo: String,
    },
    /// Apply control database migrations.
    Migrate,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tokio_postgres=warn,tower_http=warn".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let cfg = config::Config::load(&cli.config)?;
    std::fs::create_dir_all(&cfg.state_dir)?;
    let db = db::pool(&cfg.control_db_url)?;
    db::migrate(&db).await?;
    let store = storage::from_config(&cfg)?;
    let runtime = runtime::from_config(&cfg)?;
    match cli.cmd {
        Cmd::Migrate => println!("migrated"),
        Cmd::Snapshot { repo } => {
            let pg_image = match &cfg.runtime {
                config::RuntimeConfig::Docker { pg_image, .. } | config::RuntimeConfig::Kubernetes { pg_image, .. } => pg_image.clone(),
            };
            let name = snapshot::build(&cfg, &db, &store, &repo, &pg_image).await?;
            println!("{name}");
        }
        Cmd::Serve => {
            let listen = cfg.listen.clone();
            let app = Arc::new(envs::App::new(cfg, db, store, runtime)?);
            reaper::spawn(app.clone());
            let listener = tokio::net::TcpListener::bind(&listen).await?;
            tracing::info!(%listen, storage = app.store.backend(), runtime = app.runtime.kind(), "prtwin control plane up");
            axum::serve(listener, api::router(app)).await?;
        }
    }
    Ok(())
}
