use kube::{
    api::{Api, DynamicObject, ListParams},
    discovery::ApiResource,
    Client,
};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct DiskStatus {
    storage_maximum: u64,
    storage_available: u64,
    storage_scheduled: u64,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct LonghornNodeStatus {
    #[serde(default)]
    disk_status: HashMap<String, DiskStatus>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Uses local ~/.kube/config or in-cluster service account automatically
    let client = Client::try_default().await?;

    // Define the Longhorn Node CRD target
    let ar = ApiResource {
        group: "longhorn.io".into(),
        version: "v1beta2".into(),
        api_version: "longhorn.io/v1beta2".into(),
        kind: "Node".into(),
        plural: "nodes".into(),
    };

    let nodes: Api<DynamicObject> = Api::namespaced_with(client, "longhorn-system", &ar);

    for node in nodes.list(&ListParams::default()).await? {
        let node_name = node.metadata.name.unwrap_or_else(|| "unknown".into());
        println!("Node: {}", node_name);

        // Extract and deserialize just the `.status` field
        if let Some(status_val) = node.data.get("status") {
            let status: LonghornNodeStatus = serde_json::from_value(status_val.clone())?;

            for (disk_id, disk) in status.disk_status {
                let max_gb = disk.storage_maximum as f64 / 1_073_741_824.0;
                let avail_gb = disk.storage_available as f64 / 1_073_741_824.0;
                let sched_gb = disk.storage_scheduled as f64 / 1_073_741_824.0;

                println!(
                    "  Disk: {} | Max: {:.2} GiB | Avail: {:.2} GiB | Scheduled: {:.2} GiB",
                    disk_id, max_gb, avail_gb, sched_gb
                );
            }
        }
    }

    Ok(())
}
