//! iroh transport (blueprint §3). OWNER: W3.
//!
//! * [`bind_endpoint`]: load/create `<data_dir>/hub.key` (iroh `SecretKey`), bind an
//!   `iroh::Endpoint` with ALPN `turnout_protocol::rpc::ALPN`, write the `EndpointId` to
//!   `<data_dir>/hub.endpoint` for local daemons.
//! * [`serve`]: accept connections; per connection read the `StreamHeader::Control` stream,
//!   run the `Hello`/`Welcome` handshake through `DaemonHandler::node_connected`, then
//!   dispatch control frames and accept `Git` / `BlobPut` / `BlobGet` streams.
//! * [`NodeRegistry`]: map `NodeId` -> live connection; request/response correlation by
//!   `req_id`; open hub->daemon streams (`Pty`, `Vnc`, `Tcp`).

use crate::{
    config::HubConfig,
    state::{AppState, DaemonHandler},
};
use std::sync::Arc;
use turnout_protocol::{
    ids::NodeId,
    rpc::{DaemonResponse, HubRequest, RpcError, RpcResult, StreamHeader, rpc_error_codes},
};

/// Foundation implementation (W3 may extend: relay config, metrics, ...).
pub async fn bind_endpoint(cfg: &HubConfig) -> anyhow::Result<iroh::Endpoint> {
    let key_path = cfg.data_dir.join("hub.key");
    let secret = match tokio::fs::read(&key_path).await {
        Ok(bytes) => {
            let arr: [u8; 32] = bytes
                .as_slice()
                .try_into()
                .map_err(|_| anyhow::anyhow!("{} must contain 32 raw bytes", key_path.display()))?;
            iroh::SecretKey::from_bytes(&arr)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let k = iroh::SecretKey::generate();
            tokio::fs::write(&key_path, k.to_bytes()).await?;
            k
        }
        Err(e) => return Err(e.into()),
    };
    let mut builder = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(secret)
        .alpns(vec![turnout_protocol::rpc::ALPN.to_vec()]);
    if cfg.iroh_port != 0 {
        builder = builder.bind_addr(std::net::SocketAddr::from(([0, 0, 0, 0], cfg.iroh_port)))?;
    }
    let endpoint = builder.bind().await?;
    tokio::fs::write(cfg.data_dir.join("hub.endpoint"), endpoint.id().to_string()).await?;
    tracing::info!(endpoint_id = %endpoint.id(), "iroh endpoint bound");
    Ok(endpoint)
}

pub async fn serve(state: AppState, endpoint: iroh::Endpoint, handler: Arc<dyn DaemonHandler>) {
    let _ = (state, endpoint, handler);
}

/// Live daemon connections. Cheap to clone (W3: keep internals behind `Arc`).
/// Holds no `Endpoint` so W2 tests can construct it without networking.
#[derive(Clone)]
pub struct NodeRegistry {
    hub_endpoint_id: Arc<str>,
}

impl NodeRegistry {
    pub fn new(hub_endpoint_id: String) -> Self {
        Self {
            hub_endpoint_id: hub_endpoint_id.into(),
        }
    }

    /// Hub's iroh `EndpointId` as a string (what `turnoutd --hub` dials).
    pub fn hub_endpoint_id(&self) -> String {
        self.hub_endpoint_id.to_string()
    }

    pub async fn is_online(&self, node_id: NodeId) -> bool {
        let _ = node_id;
        false
    }

    /// Send a request on the node's control stream and await its response.
    pub async fn request(&self, node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
        let _ = (node_id, req);
        Err(RpcError {
            code: rpc_error_codes::UNSUPPORTED.into(),
            message: "TODO(W3)".into(),
        })
    }

    /// Open a hub->daemon bi-stream and write `header` (PTY / VNC / TCP tunnels).
    pub async fn open_stream(
        &self,
        node_id: NodeId,
        header: StreamHeader,
    ) -> anyhow::Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
        let _ = (node_id, header);
        anyhow::bail!("TODO(W3): NodeRegistry::open_stream")
    }
}
