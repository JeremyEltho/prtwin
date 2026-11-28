use crate::db;
use crate::envs::{Shared, ROLE_PREVIEW};
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub struct ApiError(StatusCode, anyhow::Error);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": format!("{:#}", self.1) }))).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.into())
    }
}

fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, anyhow::anyhow!("{what} not found"))
}

type R<T> = Result<T, ApiError>;

pub fn router(app: Shared) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/envs", get(list_envs).post(create_env))
        .route("/v1/envs/{id}", get(get_env).delete(destroy_env))
        .route("/v1/envs/{id}/suspend", post(suspend_env))
        .route("/v1/envs/{id}/resume", post(resume_env))
        .route("/envs/{id}/proxy/{*rest}", any(proxy))
        .route("/v1/snapshots", get(list_snapshots).post(build_snapshot))
        .route("/v1/runs", get(list_runs).post(create_run))
        .route("/v1/runs/{id}", get(get_run))
        .route("/v1/runs/{id}/status", post(run_status))
        .route("/v1/runs/{id}/result", post(run_result))
        .route("/v1/costs", get(costs))
        .route("/v1/traffic/{service}", get(traffic))
        .route("/v1/reaper/tick", post(reaper_tick))
        .route("/v1/github/webhook", post(webhook))
        .layer(axum::extract::DefaultBodyLimit::max(64 << 20))
        .layer(tower_http::cors::CorsLayer::permissive())
        .with_state(app)
}

#[derive(Deserialize)]
struct ListQ {
    #[serde(default)]
    all: bool,
}

async fn list_envs(State(app): State<Shared>, Query(q): Query<ListQ>) -> R<Json<Value>> {
    let envs = db::list_envs(&app.db, q.all).await?;
    let costs: Vec<_> = envs.iter().map(|e| app.env_cost(e)).collect();
    Ok(Json(json!({ "envs": envs, "costs": costs })))
}

#[derive(Deserialize)]
struct CreateEnv {
    repo: String,
    pr: i32,
    #[serde(rename = "ref")]
    rev: String,
    role: Option<String>,
}

async fn create_env(State(app): State<Shared>, Json(b): Json<CreateEnv>) -> R<Json<Value>> {
    let env = app.create_env(&b.repo, b.pr, &b.rev, b.role.as_deref().unwrap_or(ROLE_PREVIEW)).await?;
    Ok(Json(serde_json::to_value(env)?))
}

async fn get_env(State(app): State<Shared>, Path(id): Path<String>) -> R<Json<Value>> {
    let env = db::get_env(&app.db, &id).await?.ok_or_else(|| not_found("env"))?;
    let cost = app.env_cost(&env);
    Ok(Json(json!({ "env": env, "cost": cost })))
}

#[derive(Deserialize)]
struct DestroyQ {
    reason: Option<String>,
}

async fn destroy_env(State(app): State<Shared>, Path(id): Path<String>, Query(q): Query<DestroyQ>) -> R<StatusCode> {
    app.destroy_env(&id, q.reason.as_deref().unwrap_or("api")).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn suspend_env(State(app): State<Shared>, Path(id): Path<String>) -> R<Json<Value>> {
    Ok(Json(serde_json::to_value(app.suspend_env(&id).await?)?))
}

async fn resume_env(State(app): State<Shared>, Path(id): Path<String>) -> R<Json<Value>> {
    Ok(Json(serde_json::to_value(app.resume_env(&id).await?)?))
}

/// Reverse proxy into an environment. Counts as activity, and wakes a suspended env first,
/// so suspend is invisible to a reviewer apart from a cold start.
async fn proxy(
    State(app): State<Shared>,
    Path((id, rest)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> R<Response> {
    let mut env = db::get_env(&app.db, &id).await?.ok_or_else(|| not_found("env"))?;
    let mut cold_start_ms = None;
    if env.status == "suspended" {
        let t = std::time::Instant::now();
        env = app.resume_env(&id).await?;
        cold_start_ms = Some(t.elapsed().as_millis());
    }
    if env.status != "running" {
        return Err(ApiError(StatusCode::CONFLICT, anyhow::anyhow!("env is {}", env.status)));
    }
    app.touch(&id).await?;
    let q = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    let url = format!("{}/{}{}", env.app_url.unwrap_or_default(), rest, q);
    let mut req = app.http.request(reqwest::Method::from_bytes(method.as_str().as_bytes())?, url).body(body);
    for (k, v) in headers.iter() {
        if !matches!(k.as_str(), "host" | "content-length" | "connection") {
            req = req.header(k.as_str(), v.as_bytes());
        }
    }
    let resp = req.send().await?;
    let mut out = Response::builder().status(resp.status().as_u16());
    for (k, v) in resp.headers() {
        if !matches!(k.as_str(), "content-length" | "transfer-encoding" | "connection") {
            out = out.header(k.as_str(), v.as_bytes());
        }
    }
    if let Some(ms) = cold_start_ms {
        out = out.header("x-prtwin-cold-start-ms", ms.to_string());
    }
    Ok(out.body(Body::from(resp.bytes().await?))?)
}

async fn list_snapshots(State(app): State<Shared>) -> R<Json<Value>> {
    let rows = app
        .db
        .get()
        .await?
        .query("SELECT name, repo, backend, created_at, build_ms, report FROM snapshots ORDER BY created_at DESC", &[])
        .await?;
    let snaps: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "name": r.get::<_, String>(0), "repo": r.get::<_, String>(1), "backend": r.get::<_, String>(2),
                "created_at": r.get::<_, chrono::DateTime<chrono::Utc>>(3), "build_ms": r.get::<_, Option<i64>>(4),
                "report": r.get::<_, Option<Value>>(5),
            })
        })
        .collect();
    Ok(Json(json!({ "latest": app.store.latest_snapshot().await?, "snapshots": snaps })))
}

#[derive(Deserialize)]
struct BuildSnap {
    repo: String,
}

async fn build_snapshot(State(app): State<Shared>, Json(b): Json<BuildSnap>) -> R<Json<Value>> {
    let pg_image = match &app.cfg.runtime {
        crate::config::RuntimeConfig::Docker { pg_image, .. } | crate::config::RuntimeConfig::Kubernetes { pg_image, .. } => pg_image.clone(),
    };
    let name = crate::snapshot::build(&app.cfg, &app.db, &app.store, &b.repo, &pg_image).await?;
    Ok(Json(json!({ "name": name })))
}

fn run_json(r: &tokio_postgres::Row, full: bool) -> Value {
    let mut v = json!({
        "id": r.get::<_, String>("id"), "repo": r.get::<_, String>("repo"), "pr": r.get::<_, i32>("pr"),
        "base_sha": r.get::<_, String>("base_sha"), "head_sha": r.get::<_, String>("head_sha"),
        "status": r.get::<_, String>("status"), "verdict": r.get::<_, Option<String>>("verdict"),
        "created_at": r.get::<_, chrono::DateTime<chrono::Utc>>("created_at"),
        "finished_at": r.get::<_, Option<chrono::DateTime<chrono::Utc>>>("finished_at"),
        "requests": r.get::<_, Option<i32>>("requests"), "summary": r.get::<_, Option<Value>>("summary"),
        "error": r.get::<_, Option<String>>("error"),
    });
    if full {
        v["report"] = r.get::<_, Option<Value>>("report").unwrap_or(Value::Null);
        v["markdown"] = json!(r.get::<_, Option<String>>("markdown"));
        v["github"] = r.get::<_, Option<Value>>("github").unwrap_or(Value::Null);
    }
    v
}

async fn list_runs(State(app): State<Shared>) -> R<Json<Value>> {
    let rows = app.db.get().await?.query("SELECT * FROM runs ORDER BY created_at DESC LIMIT 100", &[]).await?;
    Ok(Json(json!({ "runs": rows.iter().map(|r| run_json(r, false)).collect::<Vec<_>>() })))
}

async fn get_run(State(app): State<Shared>, Path(id): Path<String>) -> R<Json<Value>> {
    let row = app.db.get().await?.query_opt("SELECT * FROM runs WHERE id = $1", &[&id]).await?.ok_or_else(|| not_found("run"))?;
    Ok(Json(run_json(&row, true)))
}

#[derive(Deserialize)]
struct CreateRun {
    repo: String,
    pr: i32,
    base: String,
    head: String,
}

async fn create_run(State(app): State<Shared>, Json(b): Json<CreateRun>) -> R<(StatusCode, Json<Value>)> {
    let id = crate::runs::start(&app, &b.repo, b.pr, &b.base, &b.head).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "id": id }))))
}

async fn costs(State(app): State<Shared>) -> R<Json<Value>> {
    let envs = db::list_envs(&app.db, true).await?;
    let per_env: Vec<_> = envs.iter().map(|e| app.env_cost(e)).collect();
    let previews: Vec<_> = per_env.iter().filter(|c| c.role == ROLE_PREVIEW).collect();
    let hours: f64 = previews.iter().map(|c| c.alive_hours).sum();
    let usd: f64 = previews.iter().map(|c| c.total_usd).sum();
    let always_on: f64 = previews.iter().map(|c| c.always_on_usd_per_hour * c.alive_hours).sum();
    Ok(Json(json!({
        "pricing": {
            "vcpu_hour": app.cfg.pricing.vcpu_hour, "gib_hour": app.cfg.pricing.gib_hour,
            "storage_gib_hour": app.cfg.pricing.storage_gib_hour,
        },
        "preview_envs": {
            "count": previews.len(), "env_hours": hours, "total_usd": usd,
            "usd_per_env_hour": if hours > 0.0 { usd / hours } else { 0.0 },
            "always_on_usd_per_env_hour": if hours > 0.0 { always_on / hours } else { 0.0 },
        },
        "envs": per_env,
    })))
}

async fn traffic(State(app): State<Shared>, Path(service): Path<String>) -> R<Json<Value>> {
    // The stream itself is written by prtwin-ingest; the control plane only reads its length.
    let key = format!("prtwin:traffic:{service}");
    let mut conn = redis::Client::open(app.cfg.redis_url.as_str())?.get_multiplexed_async_connection().await?;
    let n: usize = redis::cmd("XLEN").arg(&key).query_async(&mut conn).await?;
    Ok(Json(json!({ "service": service, "stream": key, "recorded": n })))
}

async fn reaper_tick(State(app): State<Shared>) -> R<Json<Value>> {
    Ok(Json(serde_json::to_value(crate::reaper::tick(&app).await?)?))
}

async fn webhook(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> R<Json<Value>> {
    let secret = app.cfg.github.webhook_secret_env.as_ref().and_then(|e| std::env::var(e).ok());
    let Some(secret) = secret else {
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, anyhow::anyhow!("webhook secret not configured")));
    };
    let sig = headers.get("x-hub-signature-256").and_then(|v| v.to_str().ok());
    crate::github::verify_signature(&secret, &body, sig).map_err(|e| ApiError(StatusCode::UNAUTHORIZED, e))?;
    let event = headers.get("x-github-event").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let ev: Value = serde_json::from_slice(&body)?;
    let msg = match event {
        "pull_request" => crate::github::on_pull_request(&app, &ev).await?,
        "ping" => "pong".into(),
        other => format!("ignored event {other}"),
    };
    Ok(Json(json!({ "ok": true, "result": msg })))
}

async fn run_status(State(app): State<Shared>, Path(id): Path<String>, Json(u): Json<crate::runs::StatusUpdate>) -> R<StatusCode> {
    crate::runs::update_status(&app, &id, &u).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn run_result(State(app): State<Shared>, Path(id): Path<String>, Json(r): Json<crate::runs::RunResult>) -> R<StatusCode> {
    crate::runs::record_result(&app, &id, &r).await?;
    Ok(StatusCode::NO_CONTENT)
}
