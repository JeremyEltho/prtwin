use anyhow::Result;
use chrono::{DateTime, Utc};
use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use serde::Serialize;
use tokio_postgres::{NoTls, Row};

pub type Db = Pool;

pub fn pool(url: &str) -> Result<Db> {
    let pg: tokio_postgres::Config = url.parse()?;
    let mgr = Manager::from_config(pg, NoTls, ManagerConfig { recycling_method: RecyclingMethod::Fast });
    Ok(Pool::builder(mgr).max_size(16).build()?)
}

pub async fn migrate(db: &Db) -> Result<()> {
    db.get()
        .await?
        .batch_execute(
            r#"
CREATE TABLE IF NOT EXISTS snapshots (
  name text PRIMARY KEY,
  repo text NOT NULL,
  backend text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  build_ms bigint,
  report jsonb
);
CREATE TABLE IF NOT EXISTS prs (
  repo text NOT NULL,
  pr int NOT NULL,
  state text NOT NULL DEFAULT 'open',
  head_sha text,
  base_sha text,
  title text,
  updated_at timestamptz NOT NULL DEFAULT now(),
  closed_at timestamptz,
  PRIMARY KEY (repo, pr)
);
CREATE TABLE IF NOT EXISTS envs (
  id text PRIMARY KEY,
  repo text NOT NULL,
  pr int NOT NULL,
  sha text NOT NULL,
  role text NOT NULL,
  status text NOT NULL,
  snapshot text NOT NULL,
  app_image text NOT NULL,
  app_url text,
  db_url text,
  vcpu double precision NOT NULL,
  mem_gib double precision NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  last_active_at timestamptz NOT NULL DEFAULT now(),
  running_since timestamptz,
  running_seconds double precision NOT NULL DEFAULT 0,
  storage_byte_seconds double precision NOT NULL DEFAULT 0,
  clone_bytes bigint NOT NULL DEFAULT 0,
  metered_at timestamptz NOT NULL DEFAULT now(),
  suspended_at timestamptz,
  destroyed_at timestamptz,
  destroy_reason text,
  clone_ms int,
  db_ready_ms int,
  app_ready_ms int,
  resume_ms int,
  resumes int NOT NULL DEFAULT 0,
  error text
);
CREATE INDEX IF NOT EXISTS envs_live ON envs (status) WHERE status <> 'destroyed';
CREATE TABLE IF NOT EXISTS runs (
  id text PRIMARY KEY,
  repo text NOT NULL,
  pr int NOT NULL,
  base_sha text NOT NULL,
  head_sha text NOT NULL,
  status text NOT NULL,
  verdict text,
  created_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  requests int,
  summary jsonb,
  report jsonb,
  markdown text,
  github jsonb,
  error text
);
"#,
        )
        .await?;
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct Env {
    pub id: String,
    pub repo: String,
    pub pr: i32,
    pub sha: String,
    pub role: String,
    pub status: String,
    pub snapshot: String,
    pub app_image: String,
    pub app_url: Option<String>,
    pub db_url: Option<String>,
    pub vcpu: f64,
    pub mem_gib: f64,
    pub created_at: DateTime<Utc>,
    pub last_active_at: DateTime<Utc>,
    pub running_since: Option<DateTime<Utc>>,
    pub running_seconds: f64,
    pub storage_byte_seconds: f64,
    pub clone_bytes: i64,
    pub metered_at: DateTime<Utc>,
    pub suspended_at: Option<DateTime<Utc>>,
    pub destroyed_at: Option<DateTime<Utc>>,
    pub destroy_reason: Option<String>,
    pub clone_ms: Option<i32>,
    pub db_ready_ms: Option<i32>,
    pub app_ready_ms: Option<i32>,
    pub resume_ms: Option<i32>,
    pub resumes: i32,
    pub error: Option<String>,
}

impl From<Row> for Env {
    fn from(r: Row) -> Self {
        Env {
            id: r.get("id"),
            repo: r.get("repo"),
            pr: r.get("pr"),
            sha: r.get("sha"),
            role: r.get("role"),
            status: r.get("status"),
            snapshot: r.get("snapshot"),
            app_image: r.get("app_image"),
            app_url: r.get("app_url"),
            db_url: r.get("db_url"),
            vcpu: r.get("vcpu"),
            mem_gib: r.get("mem_gib"),
            created_at: r.get("created_at"),
            last_active_at: r.get("last_active_at"),
            running_since: r.get("running_since"),
            running_seconds: r.get("running_seconds"),
            storage_byte_seconds: r.get("storage_byte_seconds"),
            clone_bytes: r.get("clone_bytes"),
            metered_at: r.get("metered_at"),
            suspended_at: r.get("suspended_at"),
            destroyed_at: r.get("destroyed_at"),
            destroy_reason: r.get("destroy_reason"),
            clone_ms: r.get("clone_ms"),
            db_ready_ms: r.get("db_ready_ms"),
            app_ready_ms: r.get("app_ready_ms"),
            resume_ms: r.get("resume_ms"),
            resumes: r.get("resumes"),
            error: r.get("error"),
        }
    }
}

pub async fn get_env(db: &Db, id: &str) -> Result<Option<Env>> {
    Ok(db.get().await?.query_opt("SELECT * FROM envs WHERE id = $1", &[&id]).await?.map(Env::from))
}

pub async fn list_envs(db: &Db, include_destroyed: bool) -> Result<Vec<Env>> {
    let sql = if include_destroyed {
        "SELECT * FROM envs ORDER BY created_at DESC LIMIT 500"
    } else {
        "SELECT * FROM envs WHERE status <> 'destroyed' ORDER BY created_at DESC"
    };
    Ok(db.get().await?.query(sql, &[]).await?.into_iter().map(Env::from).collect())
}
