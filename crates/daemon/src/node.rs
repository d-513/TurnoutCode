//! Node runtime: routes Hub traffic to the `runner` and `executor` roles, forwards bytes to
//! sandbox backend APIs (a route), and answers the local IPC socket. OWNER: W4.

use crate::{
    agent_config,
    capabilities::HostInfo,
    config::SettingsStore,
    executor::{Executor, ProvisionSpec, forward::ForwardTargets},
    hub_client::{HubHandler, HubLink, rpc_err},
    ipc::IpcHandler,
    local_cache::LocalCache,
    runner::Runner,
};
use std::sync::Arc;
use turnout_protocol::{
    ids::BlockId,
    model::{NodeCapabilities, NodeStatus},
    rpc::{
        DaemonEvent, DaemonResponse, HubRequest, InstanceOp, Json, RpcResult, SecretFiles,
        StreamHeader, Welcome, rpc_error_codes as codes,
    },
    sandboxes::SandboxBackendKind,
};

pub struct Node {
    pub link: HubLink,
    pub cache: LocalCache,
    pub runner: Option<Arc<Runner>>,
    pub executors: Vec<Arc<dyn Executor>>,
    /// Sandbox backend APIs the Hub may reach through this computer.
    pub forward: ForwardTargets,
    pub endpoint_id: String,
    pub name: String,
    pub capabilities: NodeCapabilities,
    pub host: HostInfo,
    pub settings: Arc<SettingsStore>,
}

impl Node {
    fn executor(&self, kind: SandboxBackendKind) -> RpcResult<Arc<dyn Executor>> {
        self.executors
            .iter()
            .find(|e| e.kind() == kind)
            .cloned()
            .ok_or_else(|| {
                rpc_err(
                    codes::UNSUPPORTED,
                    format!("{} does not run on this computer", kind.label()),
                )
            })
    }

    async fn child_status(
        &self,
        child_node_id: turnout_protocol::ids::NodeId,
        status: NodeStatus,
        instance: Option<String>,
    ) {
        self.link
            .emit(DaemonEvent::ChildNodeStatus {
                child_node_id,
                status,
                provider_instance: instance,
            })
            .await;
    }

    async fn handle_executor(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
        let internal = |e: anyhow::Error| rpc_err(codes::INTERNAL, e);
        match req {
            HubRequest::ExecutorProvision {
                child_node_id,
                kind,
                name,
                template,
                vm,
                guest,
                cpus,
                mem_mib,
                network,
                runtime,
            } => {
                let p = self.executor(kind)?;
                self.child_status(child_node_id, NodeStatus::Provisioning, None)
                    .await;
                let spec = ProvisionSpec {
                    child_node_id,
                    name,
                    template,
                    vm,
                    guest,
                    cpus,
                    mem_mib,
                    network,
                    runtime,
                };
                match p.provision(&spec).await {
                    Ok(instance) => Ok(DaemonResponse::Provisioned { instance }),
                    Err(e) => {
                        self.child_status(child_node_id, NodeStatus::Offline, None)
                            .await;
                        Err(internal(e))
                    }
                }
            }
            HubRequest::ExecutorOp {
                child_node_id,
                kind,
                instance,
                op,
            } => {
                let p = self.executor(kind)?;
                let status = match op {
                    InstanceOp::Status => {
                        let status = p.status(&instance).await.map_err(internal)?;
                        return Ok(DaemonResponse::InstanceStatus { status });
                    }
                    InstanceOp::Start => {
                        p.start(&instance).await.map_err(internal)?;
                        NodeStatus::Provisioning
                    }
                    InstanceOp::Stop => {
                        p.stop(&instance).await.map_err(internal)?;
                        NodeStatus::Offline
                    }
                    InstanceOp::Destroy => {
                        p.destroy(&instance).await.map_err(internal)?;
                        NodeStatus::Destroying
                    }
                };
                self.child_status(child_node_id, status, Some(instance))
                    .await;
                Ok(DaemonResponse::Ack)
            }
            _ => unreachable!(),
        }
    }
}

#[async_trait::async_trait]
impl HubHandler for Node {
    async fn handle_request(&self, req: HubRequest) -> RpcResult<DaemonResponse> {
        match req {
            HubRequest::ExecutorProvision { .. } | HubRequest::ExecutorOp { .. } => {
                self.handle_executor(req).await
            }
            HubRequest::ForwardTargets { targets } => {
                self.forward.set(targets);
                Ok(DaemonResponse::Ack)
            }
            HubRequest::SetSyncMode { mode } => {
                if let Some(r) = &self.runner {
                    r.set_sync_mode(mode);
                }
                Ok(DaemonResponse::Ack)
            }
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
            HubRequest::GetNodeConfig => Ok(DaemonResponse::NodeConfig(Box::new(Json(
                self.settings.get(),
            )))),
            HubRequest::UpdateNodeConfig { req: Json(req) } => self
                .settings
                .update(&req)
                .map(|v| DaemonResponse::NodeConfig(Box::new(Json(v))))
                .map_err(|e| rpc_err(codes::REJECTED, e)),
            HubRequest::GetHarnessUsage { harness } => Ok(DaemonResponse::HarnessUsage(
                crate::usage::fetch(harness).await,
            )),
            other => match &self.runner {
                Some(r) => r.handle(other).await,
                None => Err(rpc_err(
                    codes::UNSUPPORTED,
                    "this computer does not run chats",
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
        if let StreamHeader::Forward { target } = header {
            if let Err(e) = self.forward.serve(target, send, recv).await {
                tracing::debug!(error = %e, "forward ended");
            }
            return;
        }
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

    async fn on_connected(&self, welcome: &Welcome) {
        self.forward.set(welcome.forward_targets.clone());
        if let Some(r) = &self.runner {
            r.set_sync_mode(welcome.sync_mode);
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

    async fn local(
        &self,
        query: crate::local_view::LocalQuery,
    ) -> anyhow::Result<serde_json::Value> {
        crate::local_view::answer(&self.cache, query).await
    }

    async fn project_folders(
        &self,
    ) -> anyhow::Result<std::collections::BTreeMap<turnout_protocol::ids::ProjectId, String>> {
        self.cache.project_folders().await
    }

    async fn set_project_folder(
        &self,
        project_id: turnout_protocol::ids::ProjectId,
        path: Option<String>,
        seed_hub: bool,
    ) -> anyhow::Result<Option<String>> {
        let Some(raw) = path.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            self.cache.delete_project_folder(project_id).await?;
            return Ok(None);
        };
        let validated = crate::runner::workspace::validate_project_folder(project_id, raw).await?;
        let path_s = validated.display().to_string();
        self.cache.set_project_folder(project_id, &path_s).await?;
        if seed_hub
            && let Some(r) = &self.runner
            && let Err(e) = r.seed_project_from_folder(project_id, &validated).await
        {
            tracing::warn!(%project_id, path = %path_s, error = %e, "seeding Hub from local folder failed");
        }
        Ok(Some(path_s))
    }
}
