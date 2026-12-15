//! Node runtime: routes Hub traffic to the `runner` and `provider` roles and answers the
//! local IPC socket. OWNER: W4.

use crate::{
    agent_config,
    capabilities::HostInfo,
    hub_client::{HubHandler, HubLink, rpc_err},
    ipc::IpcHandler,
    local_cache::LocalCache,
    provider::{ComputeProvider, ProvisionSpec},
    runner::Runner,
};
use std::sync::Arc;
use turnout_protocol::{
    api::ProviderDiagnostic,
    ids::BlockId,
    model::{NodeCapabilities, NodeStatus},
    rpc::{
        DaemonEvent, DaemonResponse, HubRequest, ProviderOp, RpcResult, SecretFiles, StreamHeader,
        Welcome, rpc_error_codes as codes,
    },
};

pub struct Node {
    pub link: HubLink,
    pub cache: LocalCache,
    pub runner: Option<Arc<Runner>>,
    pub providers: Vec<Arc<dyn ComputeProvider>>,
    pub diagnostics: Vec<ProviderDiagnostic>,
    pub endpoint_id: String,
    pub name: String,
    pub capabilities: NodeCapabilities,
    pub host: HostInfo,
}

impl Node {
    fn provider_for_instance(
        &self,
        kind_hint: Option<turnout_protocol::model::ProviderKind>,
    ) -> Option<Arc<dyn ComputeProvider>> {
        match kind_hint {
            Some(k) => self.providers.iter().find(|p| p.kind() == k).cloned(),
            None => self.providers.first().cloned(),
        }
    }

    async fn handle_provider(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
        let internal = |e: anyhow::Error| rpc_err(codes::INTERNAL, e);
        match req {
            HubRequest::Provision {
                child_node_id,
                provider,
                name,
                template,
                join_token,
                hub_endpoint_id,
            } => {
                let p = self.provider_for_instance(Some(provider)).ok_or_else(|| {
                    rpc_err(
                        codes::UNSUPPORTED,
                        format!("provider {provider} not available"),
                    )
                })?;
                self.link
                    .emit(DaemonEvent::ChildNodeStatus {
                        child_node_id,
                        status: NodeStatus::Provisioning,
                        provider_instance: None,
                    })
                    .await;
                let spec = ProvisionSpec {
                    child_node_id,
                    name,
                    template,
                    join_token,
                    hub_endpoint_id,
                };
                match p.provision(&spec).await {
                    Ok(instance) => Ok(DaemonResponse::Provisioned {
                        provider_instance: instance,
                    }),
                    Err(e) => {
                        self.link
                            .emit(DaemonEvent::ChildNodeStatus {
                                child_node_id,
                                status: NodeStatus::Offline,
                                provider_instance: None,
                            })
                            .await;
                        Err(internal(e))
                    }
                }
            }
            HubRequest::ProviderOp {
                child_node_id,
                provider_instance,
                op,
            } => {
                // The instance id does not name its provider; try each until one knows it.
                let mut last_err = None;
                for p in &self.providers {
                    let r = match op {
                        ProviderOp::Start => p.start(&provider_instance).await.map(|_| None),
                        ProviderOp::Stop => p.stop(&provider_instance).await.map(|_| None),
                        ProviderOp::Destroy => p.destroy(&provider_instance).await.map(|_| None),
                        ProviderOp::Status => p.status(&provider_instance).await.map(Some),
                    };
                    match r {
                        Ok(Some(status)) => return Ok(DaemonResponse::ProviderStatus { status }),
                        Ok(None) => {
                            let status = match op {
                                ProviderOp::Start => Some(NodeStatus::Provisioning),
                                ProviderOp::Stop => Some(NodeStatus::Offline),
                                ProviderOp::Destroy => Some(NodeStatus::Destroying),
                                ProviderOp::Status => None,
                            };
                            if let Some(status) = status {
                                self.link
                                    .emit(DaemonEvent::ChildNodeStatus {
                                        child_node_id,
                                        status,
                                        provider_instance: Some(provider_instance.clone()),
                                    })
                                    .await;
                            }
                            return Ok(DaemonResponse::Ack);
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                Err(match last_err {
                    Some(e) => internal(e),
                    None => rpc_err(codes::UNSUPPORTED, "no compute providers on this node"),
                })
            }
            _ => unreachable!(),
        }
    }
}

#[async_trait::async_trait]
impl HubHandler for Node {
    async fn handle_request(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
        match req {
            HubRequest::Provision { .. } | HubRequest::ProviderOp { .. } => {
                self.handle_provider(req).await
            }
            HubRequest::ProviderDiagnostics => Ok(DaemonResponse::ProviderDiagnostics(
                self.diagnostics.clone(),
            )),
            HubRequest::ScanAgentConfig => Ok(DaemonResponse::AgentConfig(
                agent_config::home()
                    .map(|h| agent_config::scan(&h))
                    .unwrap_or_default(),
            )),
            HubRequest::ReadAgentConfig { harness, paths } => agent_config::home()
                .ok_or_else(|| anyhow::anyhow!("no home directory"))
                .and_then(|h| agent_config::read(&h, harness, &paths))
                .map(|f| DaemonResponse::AgentConfigFiles(SecretFiles(f)))
                .map_err(|e| rpc_err(codes::NOT_FOUND, e)),
            HubRequest::InspectAgentSetup { harness, nonce } => {
                let home = agent_config::home()
                    .ok_or_else(|| rpc_err(codes::NOT_FOUND, "no home directory"))?;
                let scan = agent_config::inspect(home, harness, nonce).await;
                Ok(DaemonResponse::AgentSetup(scan))
            }
            HubRequest::ReadLogin { tool, path, masked } => {
                let home = agent_config::home()
                    .ok_or_else(|| rpc_err(codes::NOT_FOUND, "no home directory"))?;
                let read = crate::logins::read(&home, &tool, path.as_deref())
                    .await
                    .map_err(|e| rpc_err(codes::NOT_FOUND, e))?;
                Ok(DaemonResponse::Login(if masked {
                    crate::logins::masked(read)
                } else {
                    read
                }))
            }
            HubRequest::CheckCredential { check, credential } => {
                let base = crate::runner::profile::tmpfs_base().unwrap_or_else(std::env::temp_dir);
                let sandbox = self.runner.as_ref().is_some_and(|r| r.sandboxed());
                let (ok, output) = crate::logins::check(&base, sandbox, &check, credential)
                    .await
                    .map_err(|e| rpc_err(codes::INTERNAL, e))?;
                Ok(DaemonResponse::Checked { ok, output })
            }
            HubRequest::ReadAgentEntry {
                harness,
                kind,
                name,
            } => agent_config::home()
                .ok_or_else(|| anyhow::anyhow!("no home directory"))
                .and_then(|h| agent_config::read_entry(&h, harness, kind, &name))
                .map(DaemonResponse::AgentEntry)
                .map_err(|e| rpc_err(codes::NOT_FOUND, e)),
            other => match &self.runner {
                Some(r) => r.handle(other).await,
                None => Err(rpc_err(
                    codes::UNSUPPORTED,
                    "this node only launches sandboxes; it does not run chats",
                )),
            },
        }
    }

    async fn handle_stream(
        &self,
        header: StreamHeader,
        mut send: iroh::endpoint::SendStream,
        recv: iroh::endpoint::RecvStream,
    ) {
        match &self.runner {
            Some(r) => r.handle_stream(header, send, recv).await,
            None => {
                let _ = send.reset(1u32.into());
            }
        }
    }

    async fn active_blocks(&self) -> Vec<BlockId> {
        self.runner
            .as_ref()
            .map(|r| r.active_blocks())
            .unwrap_or_default()
    }

    async fn on_connected(&self, _welcome: &Welcome) {
        if let Some(r) = &self.runner {
            r.on_connected().await;
        }
        let _ = self.cache.outbox_prune(7 * 24 * 3600 * 1000).await;
    }
}

#[async_trait::async_trait]
impl IpcHandler for Node {
    async fn status(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "endpoint_id": self.endpoint_id,
            "node_id": self.cache.node_id().await.ok().flatten(),
            "hub_online": self.link.is_online(),
            "outbox_pending": self.cache.outbox_pending_count().await.unwrap_or(-1),
            "capabilities": self.capabilities,
            "host": self.host,
            "runner": self.runner.as_ref().map(|r| r.status()),
        })
    }
}
