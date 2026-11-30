//! Longhorn storage stats.
//!
//! Reads the Longhorn `Node` CRDs (namespace `longhorn-system`) and
//! reports per-disk storage capacity. Intended to be called from other
//! apps: `kube` picks the in-cluster service account or the local
//! `~/.kube/config` automatically.

use kube::{
    Client,
    api::{Api, ApiResource, DynamicObject, ListParams},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Longhorn Node CRD coordinates.
const LONGHORN_GROUP: &str = "longhorn.io";
const LONGHORN_VERSION: &str = "v1beta2";
const LONGHORN_API_VERSION: &str = "longhorn.io/v1beta2";
const LONGHORN_KIND: &str = "Node";
const LONGHORN_PLURAL: &str = "nodes";
const LONGHORN_NAMESPACE: &str = "longhorn-system";

/// One row of a Longhorn Node CRD's `.status.diskStatus` (wire format).
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct DiskStatus {
    storage_maximum: u64,
    storage_available: u64,
    storage_scheduled: u64,
}

/// A Longhorn Node CRD's `.status` (only the disk part is read).
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct LonghornNodeStatus {
    #[serde(default)]
    disk_status: HashMap<String, DiskStatus>,
}

/// Storage stats for one disk on one Longhorn node. Sizes are exact
/// byte counts; display formatting is the caller's concern.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LonghornDiskStats {
    /// Name of the Longhorn node.
    pub node: String,
    /// Longhorn disk id on that node.
    pub disk_id: String,
    /// Total provisioned size of the disk, in bytes.
    pub storage_maximum: u64,
    /// Unused, unscheduled capacity, in bytes.
    pub storage_available: u64,
    /// Capacity allocated to volumes, in bytes.
    pub storage_scheduled: u64,
}

/// Lists all Longhorn nodes and returns the storage stats of their
/// disks, sorted by node then disk id. Requires cluster access
/// (in-cluster service account or `~/.kube/config`).
pub async fn mk_k8s_longhorn_disk_stats()
-> std::result::Result<Vec<LonghornDiskStats>, Box<dyn std::error::Error + Send + Sync>> {
    let client = Client::try_default().await?;

    let ar = ApiResource {
        group: LONGHORN_GROUP.into(),
        version: LONGHORN_VERSION.into(),
        api_version: LONGHORN_API_VERSION.into(),
        kind: LONGHORN_KIND.into(),
        plural: LONGHORN_PLURAL.into(),
    };
    let nodes: Api<DynamicObject> = Api::namespaced_with(client, LONGHORN_NAMESPACE, &ar);

    let mut stats = Vec::new();
    for node in nodes.list(&ListParams::default()).await? {
        let Some(status_val) = node.data.get("status") else {
            continue;
        };
        let node_name = node.metadata.name.unwrap_or_else(|| "unknown".into());
        let status: LonghornNodeStatus = serde_json::from_value(status_val.clone())?;

        for (disk_id, disk) in status.disk_status {
            stats.push(LonghornDiskStats {
                node: node_name.clone(),
                disk_id,
                storage_maximum: disk.storage_maximum,
                storage_available: disk.storage_available,
                storage_scheduled: disk.storage_scheduled,
            });
        }
    }
    stats.sort_by(|a, b| a.node.cmp(&b.node).then_with(|| a.disk_id.cmp(&b.disk_id)));
    Ok(stats)
}

/// Returns the Longhorn storage stats as a JSON payload: an array of
/// [`LonghornDiskStats`], ready to embed in an API response or a page.
pub async fn mk_k8s_longhorn_storage_stats_json()
-> std::result::Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let stats = mk_k8s_longhorn_disk_stats().await?;
    Ok(serde_json::to_string(&stats)?)
}
