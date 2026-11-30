//! Cluster node resource view.
//!
//! Combines three cluster sources into one per-node view:
//! - `v1/nodes` — role labels, capacity and allocatable CPU/memory;
//! - `v1/pods`  — per-node sum of container resource requests (all namespaces);
//! - `metrics.k8s.io/v1beta1/nodemetrics` — live CPU/memory usage, when a
//!   metrics server (e.g. metrics-server) is deployed. When it is not, the
//!   `*_usage` fields are `None` and everything else still works.
//!
//! CPU values are in millicores, memory values in exact bytes; display
//! formatting is the caller's concern.

use k8s_openapi::api::core::v1::{Node, Pod};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use kube::{
    Client,
    api::{Api, ApiResource, DynamicObject, ListParams},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Resource view for a single cluster node.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct NodeResources {
    /// Node name.
    pub name: String,
    /// `"control-plane"` or `"worker"`.
    pub role: String,
    /// Total CPU in millicores.
    pub cpu_capacity: u64,
    /// CPU available for scheduling, in millicores.
    pub cpu_allocatable: u64,
    /// Sum of pod CPU requests on the node, in millicores.
    pub cpu_requested: u64,
    /// Live CPU usage in millicores; `None` when metrics.k8s.io is
    /// unavailable.
    pub cpu_usage: Option<u64>,
    /// Total memory in bytes.
    pub mem_capacity: u64,
    /// Memory available for scheduling, in bytes.
    pub mem_allocatable: u64,
    /// Sum of pod memory requests on the node, in bytes.
    pub mem_requested: u64,
    /// Live memory usage in bytes; `None` when metrics.k8s.io is
    /// unavailable.
    pub mem_usage: Option<u64>,
}

/// Result of `mk_k8s_node_resources`: the per-node data plus, when live
/// usage could not be fetched, an explanation of why.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct NodeResourcesReport {
    pub nodes: Vec<NodeResources>,
    /// `Some` when metrics.k8s.io could not be read (absent, forbidden, or
    /// the request failed); the `*_usage` fields are then all `None`.
    pub usage_error: Option<String>,
}

const METRICS_GROUP: &str = "metrics.k8s.io";
const METRICS_VERSION: &str = "v1beta1";
const METRICS_API_VERSION: &str = "metrics.k8s.io/v1beta1";
const METRICS_KIND: &str = "NodeMetrics";
// The metrics API names its NodeMetrics resource `nodes` (not `nodemetrics`);
// the list URL is /apis/metrics.k8s.io/v1beta1/nodes — the same path
// `kubectl top nodes` uses.
const METRICS_PLURAL: &str = "nodes";

/// Lists all cluster nodes with their role, capacity/allocatable, summed pod
/// requests and (when available) live usage, sorted by node name. Requires
/// cluster access (in-cluster service account or `~/.kube/config`) with
/// read access to `nodes` and `pods` (cluster-scoped) and, for usage,
/// `metrics.k8s.io/nodes`. A metrics failure is reported in
/// `NodeResourcesReport::usage_error` rather than as an error, so the
/// capacity/requested data is still usable.
pub async fn mk_k8s_node_resources()
-> std::result::Result<NodeResourcesReport, Box<dyn std::error::Error + Send + Sync>> {
    let client = Client::try_default().await?;

    let nodes = Api::<Node>::all(client.clone())
        .list(&ListParams::default())
        .await?;
    let pods = Api::<Pod>::all(client.clone())
        .list(&ListParams::default())
        .await?;
    let (usage, usage_error) = match fetch_node_usage(&client).await {
        Ok(usage) => (usage, None),
        Err(err) => (
            HashMap::new(),
            Some(format!("metrics.k8s.io API unavailable: {err}")),
        ),
    };

    // Per-node pod requests. A pod's effective request is the larger of the
    // sum over its containers and the maximum over its init containers
    // (Kubernetes scheduling semantics).
    let mut requests: HashMap<String, (u64, u64)> = HashMap::new();
    for pod in &pods {
        let Some(node_name) = pod.spec.as_ref().and_then(|spec| spec.node_name.clone()) else {
            continue;
        };
        let container_sum = sum_requests(
            pod.spec
                .as_ref()
                .map(|spec| spec.containers.iter())
                .unwrap_or_default(),
        );
        let init_max = pod
            .spec
            .as_ref()
            .and_then(|spec| spec.init_containers.as_deref())
            .unwrap_or_default()
            .iter()
            .map(request_of)
            .max()
            .unwrap_or((0, 0));
        let effective = (
            container_sum.0.max(init_max.0),
            container_sum.1.max(init_max.1),
        );
        let entry = requests.entry(node_name).or_insert((0, 0));
        entry.0 += effective.0;
        entry.1 += effective.1;
    }

    let mut resources = Vec::with_capacity(nodes.items.len());
    for node in &nodes.items {
        let name = node.metadata.name.clone().unwrap_or_default();
        let (cpu_capacity, cpu_allocatable) = (
            resource_quantity(node, "capacity", "cpu"),
            resource_quantity(node, "allocatable", "cpu"),
        );
        let (mem_capacity, mem_allocatable) = (
            resource_quantity(node, "capacity", "memory"),
            resource_quantity(node, "allocatable", "memory"),
        );
        let (cpu_requested, mem_requested) = requests.get(&name).copied().unwrap_or((0, 0));
        let (cpu_usage, mem_usage) = usage.get(&name).copied().unwrap_or((None, None));
        resources.push(NodeResources {
            name,
            role: node_role(&node.metadata.labels),
            cpu_capacity,
            cpu_allocatable,
            cpu_requested,
            cpu_usage,
            mem_capacity,
            mem_allocatable,
            mem_requested,
            mem_usage,
        });
    }
    resources.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(NodeResourcesReport {
        nodes: resources,
        usage_error,
    })
}

/// Live per-node usage from metrics.k8s.io; `None` when the API is absent
/// (no metrics server) or the request fails.
async fn fetch_node_usage(
    client: &kube::Client,
) -> std::result::Result<HashMap<String, (Option<u64>, Option<u64>)>, kube::Error> {
    let ar = ApiResource {
        group: METRICS_GROUP.into(),
        version: METRICS_VERSION.into(),
        api_version: METRICS_API_VERSION.into(),
        kind: METRICS_KIND.into(),
        plural: METRICS_PLURAL.into(),
    };
    let metrics: Api<DynamicObject> = Api::all_with(client.clone(), &ar);
    let list = metrics.list(&ListParams::default()).await?;
    let mut usage = HashMap::new();
    for item in &list.items {
        let Some(name) = item.metadata.name.as_deref() else {
            continue;
        };
        usage.insert(name.to_string(), node_usage_of(item));
    }
    Ok(usage)
}

/// Extracts live (cpu millicores, memory bytes) usage from a NodeMetrics
/// object. `usage` is a top-level field of NodeMetrics, not nested under
/// `status`.
fn node_usage_of(item: &DynamicObject) -> (Option<u64>, Option<u64>) {
    let usage_map = item
        .data
        .get("usage")
        .and_then(|usage| usage.as_object())
        .cloned()
        .unwrap_or_default();
    let cpu = usage_map
        .get("cpu")
        .and_then(|v| v.as_str())
        .map(parse_cpu_millis);
    let mem = usage_map
        .get("memory")
        .and_then(|v| v.as_str())
        .map(parse_mem_bytes);
    (cpu, mem)
}

/// Reads `.status.<status_key>.<resource>` of a Node as a parsed quantity.
fn resource_quantity(node: &Node, status_key: &str, resource: &str) -> u64 {
    let quantity = node
        .status
        .as_ref()
        .and_then(|status| match status_key {
            "capacity" => status.capacity.as_ref(),
            "allocatable" => status.allocatable.as_ref(),
            _ => None,
        })
        .and_then(|resources| resources.get(resource));
    match quantity {
        Some(q) if resource == "cpu" => quantity_cpu_millicores(q),
        Some(q) => quantity_mem_bytes(q),
        None => 0,
    }
}

fn node_role(labels: &Option<std::collections::BTreeMap<String, String>>) -> String {
    let roles: Vec<&str> = labels
        .as_ref()
        .map(|labels| {
            labels
                .keys()
                .filter_map(|key| {
                    key.strip_prefix("node-role.kubernetes.io/")
                        .filter(|value| !value.is_empty())
                })
                .collect()
        })
        .unwrap_or_default();
    if roles
        .iter()
        .any(|role| *role == "control-plane" || *role == "master")
    {
        "control-plane".to_string()
    } else {
        "worker".to_string()
    }
}

/// Sums the resource requests of a set of containers.
fn sum_requests<'a>(
    containers: impl Iterator<Item = &'a k8s_openapi::api::core::v1::Container>,
) -> (u64, u64) {
    containers
        .map(request_of)
        .fold((0, 0), |(cc, cm), (c, m)| (cc + c, cm + m))
}

fn request_of(container: &k8s_openapi::api::core::v1::Container) -> (u64, u64) {
    let requests = container
        .resources
        .as_ref()
        .and_then(|resources| resources.requests.as_ref());
    let quantity = |key: &str| requests.and_then(|requests| requests.get(key));
    let cpu = quantity("cpu").map(quantity_cpu_millicores).unwrap_or(0);
    let mem = quantity("memory").map(quantity_mem_bytes).unwrap_or(0);
    (cpu, mem)
}

/// A k8s-openapi CPU quantity in millicores.
fn quantity_cpu_millicores(q: &Quantity) -> u64 {
    parse_cpu_millis(&q.0)
}

/// A k8s-openapi memory quantity in bytes.
fn quantity_mem_bytes(q: &Quantity) -> u64 {
    parse_mem_bytes(&q.0)
}

/// Raw CPU quantity string (e.g. `"4"`, `"4500m"`) to millicores.
fn parse_cpu_millis(s: &str) -> u64 {
    let s = s.trim();
    if let Some(milli) = s.strip_suffix('m') {
        milli.trim().parse().unwrap_or(0)
    } else {
        s.parse::<f64>()
            .map(|cores| (cores * 1000.0) as u64)
            .unwrap_or(0)
    }
}

/// Raw memory quantity string (e.g. `"16Gi"`, `"800Mi"`, `"1234567"`) to
/// bytes.
fn parse_mem_bytes(s: &str) -> u64 {
    let s = s.trim();
    let split = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let value: f64 = s[..split].parse().unwrap_or(0.0);
    let multiplier: f64 = match &s[split..] {
        "" => 1.0,
        "m" => 1e-3,
        "k" => 1e3,
        "K" => 2.0_f64.powi(10),
        "M" => 1e6,
        "Mi" => 2.0_f64.powi(20),
        "G" => 1e9,
        "Gi" => 2.0_f64.powi(30),
        "T" => 1e12,
        "Ti" => 2.0_f64.powi(40),
        "P" => 1e15,
        "Pi" => 2.0_f64.powi(50),
        "E" => 1e18,
        "Ei" => 2.0_f64.powi(60),
        _ => 1.0,
    };
    (value * multiplier) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn test_parse_cpu_millis() {
        assert_eq!(parse_cpu_millis("4"), 4000);
        assert_eq!(parse_cpu_millis("4500m"), 4500);
        assert_eq!(parse_cpu_millis("0.5"), 500);
        assert_eq!(parse_cpu_millis("bogus"), 0);
    }

    #[test]
    fn test_parse_mem_bytes() {
        assert_eq!(parse_mem_bytes("16Gi"), 16u64 * 1024u64.pow(3));
        assert_eq!(parse_mem_bytes("800Mi"), 800u64 * 1024u64.pow(2));
        assert_eq!(parse_mem_bytes("1234567"), 1234567);
        assert_eq!(parse_mem_bytes("1G"), 1_000_000_000);
        assert_eq!(parse_mem_bytes("bogus"), 0);
    }

    #[test]
    fn test_node_usage_of() {
        let item: DynamicObject = serde_json::from_value(serde_json::json!({
            "apiVersion": "metrics.k8s.io/v1beta1",
            "kind": "NodeMetrics",
            "metadata": { "name": "mkworker1" },
            "timestamp": "2026-11-29T00:00:00Z",
            "window": "300s",
            "usage": { "cpu": "450m", "memory": "1Gi" }
        }))
        .unwrap();
        assert_eq!(node_usage_of(&item), (Some(450), Some(1024u64.pow(3))));

        let empty: DynamicObject =
            serde_json::from_value(serde_json::json!({ "metadata": { "name": "x" } })).unwrap();
        assert_eq!(node_usage_of(&empty), (None, None));
    }

    #[test]
    fn test_node_metrics_url_path() {
        use kube::Resource;
        let ar = ApiResource {
            group: METRICS_GROUP.into(),
            version: METRICS_VERSION.into(),
            api_version: METRICS_API_VERSION.into(),
            kind: METRICS_KIND.into(),
            plural: METRICS_PLURAL.into(),
        };
        // Regression: the metrics API resource is `nodes`, so the list URL
        // must be /apis/metrics.k8s.io/v1beta1/nodes (what `kubectl top nodes`
        // hits). A wrong plural here 404s and silently drops all usage data.
        assert_eq!(
            DynamicObject::url_path(&ar, None),
            "/apis/metrics.k8s.io/v1beta1/nodes"
        );
    }

    #[test]
    fn test_node_role() {
        let mut labels = BTreeMap::new();
        labels.insert(
            "node-role.kubernetes.io/control-plane".to_string(),
            "".to_string(),
        );
        assert_eq!(node_role(&Some(labels.clone())), "control-plane");
        labels.clear();
        labels.insert("node-role.kubernetes.io/worker".to_string(), "".to_string());
        assert_eq!(node_role(&Some(labels.clone())), "worker");
        assert_eq!(node_role(&None), "worker");
    }
}
