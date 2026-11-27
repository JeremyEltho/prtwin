//! Kubernetes runtime: one namespace per environment.
//!
//! The clone lives on a storage node's ZFS pool, so Postgres is pinned there with a node
//! selector and mounts the clone's mountpoint via hostPath. Suspend scales both Deployments to
//! zero (the clone stays); resume scales back to one. Destroy deletes the namespace.

use super::{Endpoints, EnvSpec, Runtime};
use crate::config::Resources;
use crate::util::{http_ok, pg_ready, wait_until};
use anyhow::{Context, Result};
use async_trait::async_trait;
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Namespace, ResourceQuota, Service};
use kube::api::{DeleteParams, ListParams, Patch, PatchParams};
use kube::{Api, Client};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const PG_PASSWORD: &str = "prtwin";
const MANAGER: &str = "prtwin-control";

pub struct KubeRuntime {
    pg_image: String,
    node_selector: BTreeMap<String, String>,
    res: Resources,
    otlp_endpoint: String,
    http: reqwest::Client,
}

fn ns(id: &str) -> String {
    format!("prtwin-{id}")
}

/// Every object for one environment, in apply order. Pure, so it is unit testable without a cluster.
pub fn manifests(
    spec: &EnvSpec,
    pg_image: &str,
    node_selector: &BTreeMap<String, String>,
    res: &Resources,
    otlp_endpoint: &str,
    replicas: i32,
) -> Vec<Value> {
    let ns = ns(&spec.id);
    let labels = json!({ "app.kubernetes.io/managed-by": MANAGER, "prtwin.dev/env": spec.id });
    let mut app_env = vec![
        json!({ "name": "DATABASE_URL", "value": format!("postgres://postgres:{PG_PASSWORD}@pg:5432/{}", spec.database) }),
        json!({ "name": "OTEL_SERVICE_NAME", "value": spec.service }),
        json!({ "name": "PRTWIN_DETERMINISTIC", "value": "1" }),
    ];
    if spec.record {
        app_env.push(json!({ "name": "PRTWIN_RECORD", "value": "1" }));
        app_env.push(json!({ "name": "OTEL_EXPORTER_OTLP_ENDPOINT", "value": otlp_endpoint }));
    }
    let cpu_total = res.cpu();
    let mem_total = res.pg_mem_mb + res.app_mem_mb;
    vec![
        json!({ "apiVersion": "v1", "kind": "Namespace", "metadata": { "name": ns, "labels": labels } }),
        json!({
            "apiVersion": "v1", "kind": "ResourceQuota",
            "metadata": { "name": "prtwin", "namespace": ns, "labels": labels },
            "spec": { "hard": { "limits.cpu": format!("{cpu_total}"), "limits.memory": format!("{mem_total}Mi"), "pods": "4" } }
        }),
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "pg", "namespace": ns, "labels": labels },
            "spec": {
                "replicas": replicas,
                "strategy": { "type": "Recreate" },
                "selector": { "matchLabels": { "prtwin.dev/role": "pg" } },
                "template": {
                    "metadata": { "labels": { "prtwin.dev/role": "pg", "prtwin.dev/env": spec.id } },
                    "spec": {
                        "nodeSelector": node_selector,
                        "terminationGracePeriodSeconds": 15,
                        "containers": [{
                            "name": "postgres", "image": pg_image,
                            "args": ["-c", "shared_buffers=128MB", "-c", "synchronous_commit=off", "-c", "max_connections=40"],
                            "env": [{ "name": "POSTGRES_PASSWORD", "value": PG_PASSWORD }],
                            "ports": [{ "containerPort": 5432 }],
                            "readinessProbe": { "exec": { "command": ["pg_isready", "-U", "postgres"] }, "periodSeconds": 1 },
                            "resources": {
                                "requests": { "cpu": format!("{}", res.pg_cpu), "memory": format!("{}Mi", res.pg_mem_mb) },
                                "limits": { "cpu": format!("{}", res.pg_cpu), "memory": format!("{}Mi", res.pg_mem_mb) }
                            },
                            "volumeMounts": [{ "name": "pgdata", "mountPath": "/var/lib/postgresql/data" }]
                        }],
                        "volumes": [{ "name": "pgdata", "hostPath": { "path": spec.pg_data.to_string_lossy(), "type": "Directory" } }]
                    }
                }
            }
        }),
        json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": { "name": "pg", "namespace": ns, "labels": labels },
            "spec": { "selector": { "prtwin.dev/role": "pg" }, "ports": [{ "port": 5432 }] }
        }),
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "app", "namespace": ns, "labels": labels },
            "spec": {
                "replicas": replicas,
                "selector": { "matchLabels": { "prtwin.dev/role": "app" } },
                "template": {
                    "metadata": { "labels": { "prtwin.dev/role": "app", "prtwin.dev/env": spec.id } },
                    "spec": {
                        "containers": [{
                            "name": "app", "image": spec.app_image, "imagePullPolicy": "IfNotPresent",
                            "env": app_env,
                            "ports": [{ "containerPort": 3000 }],
                            "readinessProbe": { "httpGet": { "path": "/healthz", "port": 3000 }, "periodSeconds": 1 },
                            "resources": {
                                "requests": { "cpu": format!("{}", res.app_cpu), "memory": format!("{}Mi", res.app_mem_mb) },
                                "limits": { "cpu": format!("{}", res.app_cpu), "memory": format!("{}Mi", res.app_mem_mb) }
                            }
                        }]
                    }
                }
            }
        }),
        json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": { "name": "app", "namespace": ns, "labels": labels },
            "spec": { "selector": { "prtwin.dev/role": "app" }, "ports": [{ "port": 3000 }] }
        }),
    ]
}

impl KubeRuntime {
    pub fn new(pg_image: String, node_selector: BTreeMap<String, String>, res: Resources, otlp_endpoint: String) -> Self {
        Self { pg_image, node_selector, res, otlp_endpoint, http: reqwest::Client::new() }
    }

    async fn client(&self) -> Result<Client> {
        Client::try_default().await.context("connecting to Kubernetes (in cluster config or KUBECONFIG)")
    }

    fn endpoints(spec: &EnvSpec) -> Endpoints {
        let ns = ns(&spec.id);
        Endpoints {
            app_url: format!("http://app.{ns}.svc.cluster.local:3000"),
            db_url: format!("postgres://postgres:{PG_PASSWORD}@pg.{ns}.svc.cluster.local:5432/{}", spec.database),
        }
    }

    async fn apply(&self, spec: &EnvSpec, only: Option<&str>, replicas: i32) -> Result<()> {
        let c = self.client().await?;
        let pp = PatchParams::apply(MANAGER).force();
        for obj in manifests(spec, &self.pg_image, &self.node_selector, &self.res, &self.otlp_endpoint, replicas) {
            let kind = obj["kind"].as_str().unwrap_or_default().to_string();
            let name = obj["metadata"]["name"].as_str().unwrap_or_default().to_string();
            if let Some(o) = only {
                if !(kind == "Deployment" && name == o) && !(kind == "Service" && name == o) {
                    continue;
                }
            }
            let namespace = ns(&spec.id);
            match kind.as_str() {
                "Namespace" => {
                    Api::<Namespace>::all(c.clone()).patch(&name, &pp, &Patch::Apply(&obj)).await?;
                }
                "ResourceQuota" => {
                    Api::<ResourceQuota>::namespaced(c.clone(), &namespace).patch(&name, &pp, &Patch::Apply(&obj)).await?;
                }
                "Deployment" => {
                    Api::<Deployment>::namespaced(c.clone(), &namespace).patch(&name, &pp, &Patch::Apply(&obj)).await?;
                }
                "Service" => {
                    Api::<Service>::namespaced(c.clone(), &namespace).patch(&name, &pp, &Patch::Apply(&obj)).await?;
                }
                other => anyhow::bail!("unexpected kind {other}"),
            }
        }
        Ok(())
    }

    async fn scale(&self, id: &str, replicas: i32) -> Result<()> {
        let c = self.client().await?;
        let api = Api::<Deployment>::namespaced(c, &ns(id));
        let pp = PatchParams::default();
        for name in ["app", "pg"] {
            api.patch_scale(name, &pp, &Patch::Merge(json!({ "spec": { "replicas": replicas } }))).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Runtime for KubeRuntime {
    fn kind(&self) -> &'static str {
        "kubernetes"
    }

    async fn start_db(&self, spec: &EnvSpec) -> Result<String> {
        // Namespace and quota first, then the pg Deployment and Service.
        let c = self.client().await?;
        let pp = PatchParams::apply(MANAGER).force();
        let objs = manifests(spec, &self.pg_image, &self.node_selector, &self.res, &self.otlp_endpoint, 1);
        Api::<Namespace>::all(c.clone()).patch(&ns(&spec.id), &pp, &Patch::Apply(&objs[0])).await?;
        Api::<ResourceQuota>::namespaced(c.clone(), &ns(&spec.id)).patch("prtwin", &pp, &Patch::Apply(&objs[1])).await?;
        self.apply(spec, Some("pg"), 1).await?;
        let url = Self::endpoints(spec).db_url;
        wait_until(Duration::from_secs(120), Duration::from_millis(100), "postgres", || pg_ready(&url)).await?;
        Ok(url)
    }

    async fn start_app(&self, spec: &EnvSpec) -> Result<Endpoints> {
        self.apply(spec, Some("app"), 1).await?;
        let ep = Self::endpoints(spec);
        let health = format!("{}/healthz", ep.app_url);
        wait_until(Duration::from_secs(120), Duration::from_millis(100), "app health", || http_ok(&self.http, &health)).await?;
        Ok(ep)
    }

    async fn suspend(&self, id: &str) -> Result<()> {
        self.scale(id, 0).await
    }

    async fn resume(&self, spec: &EnvSpec) -> Result<Endpoints> {
        self.scale(&spec.id, 1).await?;
        let ep = Self::endpoints(spec);
        let db = ep.db_url.clone();
        wait_until(Duration::from_secs(120), Duration::from_millis(100), "postgres", || pg_ready(&db)).await?;
        let health = format!("{}/healthz", ep.app_url);
        wait_until(Duration::from_secs(120), Duration::from_millis(100), "app health", || http_ok(&self.http, &health)).await?;
        Ok(ep)
    }

    async fn destroy(&self, id: &str) -> Result<()> {
        let c = self.client().await?;
        match Api::<Namespace>::all(c).delete(&ns(id), &DeleteParams::default()).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn list(&self) -> Result<Vec<String>> {
        let c = self.client().await?;
        let lp = ListParams::default().labels(&format!("app.kubernetes.io/managed-by={MANAGER}"));
        let list = Api::<Namespace>::all(c).list(&lp).await?;
        Ok(list
            .items
            .into_iter()
            .filter_map(|n| n.metadata.labels.and_then(|l| l.get("prtwin.dev/env").cloned()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> EnvSpec {
        EnvSpec {
            id: "abc123".into(),
            pg_data: "/tank/prtwin/envs/abc123".into(),
            database: "shop".into(),
            app_image: "prtwin/shop:deadbeef".into(),
            record: false,
            service: "shop".into(),
        }
    }

    #[test]
    fn manifests_deserialize_into_typed_objects() {
        let objs = manifests(&spec(), "postgres:16-alpine", &BTreeMap::from([("prtwin.dev/storage".into(), "zfs".into())]), &Resources::default(), "http://cp", 1);
        assert_eq!(objs.len(), 6);
        let _: Namespace = serde_json::from_value(objs[0].clone()).unwrap();
        let _: ResourceQuota = serde_json::from_value(objs[1].clone()).unwrap();
        let pg: Deployment = serde_json::from_value(objs[2].clone()).unwrap();
        let _: Service = serde_json::from_value(objs[3].clone()).unwrap();
        let app: Deployment = serde_json::from_value(objs[4].clone()).unwrap();
        let pod = pg.spec.template.spec.unwrap();
        assert_eq!(pod.volumes.unwrap()[0].host_path.as_ref().unwrap().path, "/tank/prtwin/envs/abc123");
        assert_eq!(pod.node_selector.unwrap()["prtwin.dev/storage"], "zfs");
        let env = app.spec.template.spec.unwrap().containers[0].env.clone().unwrap();
        assert!(env.iter().all(|e| e.name != "PRTWIN_RECORD"));
    }

    #[test]
    fn suspended_manifests_have_zero_replicas() {
        let objs = manifests(&spec(), "pg", &BTreeMap::new(), &Resources::default(), "http://cp", 0);
        let d: Deployment = serde_json::from_value(objs[2].clone()).unwrap();
        assert_eq!(d.spec.replicas, Some(0));
    }
}
