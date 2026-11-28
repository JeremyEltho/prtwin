//! Background lifecycle loop: meter, auto suspend idle envs, destroy abandoned or closed ones,
//! and garbage collect anything the runtime or storage has that the database does not.

use crate::db;
use crate::envs::{Shared, ROLE_PREVIEW, ROLE_RECORD};
use anyhow::Result;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tracing::{info, warn};

/// Run envs (base/head) belong to a replay that should never take this long.
const RUN_ENV_TTL_SECS: i64 = 3600;

#[derive(Debug, Default, Serialize)]
pub struct TickReport {
    pub metered: usize,
    pub suspended: Vec<String>,
    pub destroyed: Vec<(String, String)>,
    pub orphans_removed: Vec<String>,
}

pub async fn tick(app: &Shared) -> Result<TickReport> {
    let mut rep = TickReport::default();
    let lc = &app.cfg.lifecycle;
    let now = chrono::Utc::now();
    // PR -> when it was closed. Only envs created before the close belong to the closed PR; anything
    // created later (a reopen racing the webhook, a manual run on an old PR number) is left alone.
    let closed: HashMap<(String, i32), chrono::DateTime<chrono::Utc>> = app
        .db
        .get()
        .await?
        .query("SELECT repo, pr, coalesce(closed_at, updated_at) FROM prs WHERE state = 'closed'", &[])
        .await?
        .into_iter()
        .map(|r| ((r.get(0), r.get(1)), r.get(2)))
        .collect();
    let live = db::list_envs(&app.db, false).await?;
    for e in &live {
        if e.status == "running" || e.status == "suspended" {
            app.meter(&e.id).await.ok();
            rep.metered += 1;
        }
        let idle = (now - e.last_active_at).num_seconds();
        let closed_before = closed.get(&(e.repo.clone(), e.pr)).is_some_and(|at| e.created_at <= *at);
        let destroy_reason = if closed_before {
            Some("pr_closed")
        } else if e.role == ROLE_PREVIEW && idle > lc.abandon_after_secs as i64 {
            Some("abandoned")
        } else if e.role != ROLE_PREVIEW && e.role != ROLE_RECORD && idle > RUN_ENV_TTL_SECS {
            Some("abandoned")
        } else {
            None
        };
        if let Some(reason) = destroy_reason {
            match app.destroy_env(&e.id, reason).await {
                Ok(()) => rep.destroyed.push((e.id.clone(), reason.into())),
                Err(err) => warn!(id = %e.id, "destroy failed: {err:#}"),
            }
            continue;
        }
        if e.role == ROLE_PREVIEW && e.status == "running" && idle > lc.idle_suspend_secs as i64 {
            match app.suspend_env(&e.id).await {
                Ok(_) => rep.suspended.push(e.id.clone()),
                Err(err) => warn!(id = %e.id, "suspend failed: {err:#}"),
            }
        }
    }
    // Orphans: compute or clones with no live row (crash mid provision, manual edits).
    let known: HashSet<String> = db::list_envs(&app.db, false).await?.into_iter().map(|e| e.id).collect();
    for id in app.runtime.list().await.unwrap_or_default() {
        if !known.contains(&id) {
            app.runtime.destroy(&id).await.ok();
            rep.orphans_removed.push(format!("runtime:{id}"));
        }
    }
    for id in app.store.list_clones().await.unwrap_or_default() {
        if !known.contains(&id) {
            app.store.destroy_clone(&id).await.ok();
            rep.orphans_removed.push(format!("clone:{id}"));
        }
    }
    if !rep.suspended.is_empty() || !rep.destroyed.is_empty() || !rep.orphans_removed.is_empty() {
        info!(?rep, "reaper tick");
    }
    Ok(rep)
}

pub fn spawn(app: Shared) {
    tokio::spawn(async move {
        let every = Duration::from_secs(app.cfg.lifecycle.reaper_interval_secs.max(1));
        loop {
            tokio::time::sleep(every).await;
            if let Err(e) = tick(&app).await {
                warn!("reaper: {e:#}");
            }
        }
    });
}
