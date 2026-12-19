//! Sandbox backends as the scheduler sees them (`crate::sandboxes`): list, configure, test,
//! provision and destroy. Built-in backends (run by a node's executor role) are wrapped in
//! [`BuiltInBackend`], so the rest only ever talks to a [`SandboxBackend`].

use super::{Dispatch, Scheduler};
use crate::{
    db::{self, sandboxes::BackendRow},
    error::{ApiErr, ApiResult},
    sandboxes::{self as sb, CreateSpec, Problem, SandboxBackend},
};
use std::{collections::BTreeMap, sync::Arc};
use turnout_protocol::{
    events::ServerEvent,
    ids::NodeId,
    model::{IsolationTier, Node, NodeCapabilities, NodeStatus},
    now_ms,
    rpc::{DaemonResponse, HubRequest, InstanceOp},
    sandboxes::{
        BackendFamily, BackendRoute, BackendStatus, BackendTestResult, CreateSandboxBackendRequest,
        GuestBootstrap, ProvisionSandboxRequest, SandboxBackend as BackendView, SandboxBackendKind,
        SandboxCapabilities, UpdateSandboxBackendRequest, built_in_id, parse_built_in_id,
    },
};

/// A built-in backend on a computer, driven over the node's control stream.
pub struct BuiltInBackend {
    host: NodeId,
    kind: SandboxBackendKind,
    caps: SandboxCapabilities,
    dispatch: Arc<dyn Dispatch>,
    online: bool,
}

#[async_trait::async_trait]
impl SandboxBackend for BuiltInBackend {
    fn kind(&self) -> SandboxBackendKind {
        self.kind
    }

    async fn probe(&self) -> Result<SandboxCapabilities, Problem> {
        if !self.online {
            return Err(Problem {
                status: BackendStatus::RouteOffline,
                reason: "the computer it runs on is offline".into(),
            });
        }
        Ok(self.caps)
    }

    async fn create(&self, spec: &CreateSpec) -> anyhow::Result<String> {
        let req = HubRequest::ExecutorProvision {
            child_node_id: spec.child,
            kind: self.kind,
            name: spec.name.clone(),
            template: spec.template.clone(),
            vm: spec.vm,
            guest: spec.guest.clone(),
        };
        match self.dispatch.request(self.host, req).await {
            Ok(DaemonResponse::Provisioned { instance }) => Ok(instance),
            Ok(other) => anyhow::bail!("unexpected answer {other:?}"),
            Err(e) => anyhow::bail!("{}", e.message),
        }
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        self.op(instance, InstanceOp::Destroy).await.map(|_| ())
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        match self.op(instance, InstanceOp::Status).await? {
            DaemonResponse::InstanceStatus { status } => Ok(status),
            other => anyhow::bail!("unexpected answer {other:?}"),
        }
    }
}

impl BuiltInBackend {
    async fn op(&self, instance: &str, op: InstanceOp) -> anyhow::Result<DaemonResponse> {
        // The child id is only used for status events on the node's side.
        let req = HubRequest::ExecutorOp {
            child_node_id: NodeId::new(),
            kind: self.kind,
            instance: instance.to_owned(),
            op,
        };
        self.dispatch
            .request(self.host, req)
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.message))
    }
}

fn view_of_row(
    row: &BackendRow,
    probe: Option<&Result<SandboxCapabilities, Problem>>,
    count: u32,
) -> BackendView {
    let (status, reason, capabilities) = match probe {
        Some(Ok(c)) => (BackendStatus::Ok, None, *c),
        Some(Err(p)) => (
            p.status,
            Some(p.reason.clone()),
            SandboxCapabilities::default(),
        ),
        None => (
            BackendStatus::Unreachable,
            Some("not checked yet".into()),
            SandboxCapabilities::default(),
        ),
    };
    BackendView {
        id: row.id.clone(),
        name: row.name.clone(),
        kind: row.kind,
        family: BackendFamily::Connected,
        description: row.kind.description().into(),
        route: Some(row.route.clone()),
        host_node: None,
        status,
        reason,
        capabilities,
        settings: row.settings.clone(),
        secrets_set: row.secret_names.clone(),
        sandbox_count: count,
        created_at: row.created_at,
    }
}

impl Scheduler {
    /// Every backend: the connected ones (probed, at most every 30 s) and the built-in ones of
    /// every computer.
    pub async fn sandbox_backends(&self) -> ApiResult<Vec<BackendView>> {
        let state = &self.state;
        let rows = db::sandboxes::list(&state.db).await?;
        let probes = futures::future::join_all(rows.iter().map(|row| async move {
            if let Some(p) = sb::cached_probe(&row.id) {
                return p;
            }
            match sb::open_configured(state, row) {
                Ok(b) => sb::probe(&row.id, b.as_ref()).await,
                Err(p) => Err(p),
            }
        }))
        .await;
        let mut out = Vec::new();
        for (row, probe) in rows.iter().zip(probes) {
            let count = db::nodes::count_for_backend(&state.db, &row.id).await?;
            out.push(view_of_row(row, Some(&probe), count));
        }
        for node in db::nodes::list(&state.db).await? {
            if node.isolation_tier == IsolationTier::Sandboxed {
                continue;
            }
            for e in &node.capabilities.built_in {
                let id = built_in_id(node.id, e.kind);
                let online = matches!(node.status, NodeStatus::Online | NodeStatus::Draining);
                let (status, reason) = if !e.available {
                    let mut r = e.detail.clone();
                    if let Some(h) = &e.hint {
                        r = format!("{r}. {h}");
                    }
                    (BackendStatus::Misconfigured, Some(r))
                } else if !online {
                    (
                        BackendStatus::RouteOffline,
                        Some(format!("{} is offline", node.name)),
                    )
                } else {
                    (BackendStatus::Ok, None)
                };
                out.push(BackendView {
                    sandbox_count: db::nodes::count_for_backend(&state.db, &id).await?,
                    id,
                    name: format!("{} on {}", e.kind.label(), node.name),
                    kind: e.kind,
                    family: BackendFamily::BuiltIn,
                    description: e.kind.description().into(),
                    route: None,
                    host_node: Some(node.id),
                    status,
                    reason,
                    capabilities: e.capabilities,
                    settings: serde_json::json!({}),
                    secrets_set: Vec::new(),
                    created_at: 0,
                });
            }
        }
        Ok(out)
    }

    pub async fn sandbox_backend(&self, id: &str) -> ApiResult<BackendView> {
        self.sandbox_backends()
            .await?
            .into_iter()
            .find(|b| b.id == id)
            .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))
    }

    fn check_secret_names(
        kind: SandboxBackendKind,
        names: impl Iterator<Item = String>,
    ) -> ApiResult<()> {
        let allowed = sb::secret_names(kind);
        for n in names {
            if !allowed.contains(&n.as_str()) {
                return Err(ApiErr::BadRequest(format!(
                    "{} has no secret `{n}` (it has: {})",
                    kind.label(),
                    allowed.join(", ")
                )));
            }
        }
        Ok(())
    }

    pub async fn create_sandbox_backend(
        &self,
        req: CreateSandboxBackendRequest,
    ) -> ApiResult<BackendView> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        if req.kind.family() != BackendFamily::Connected {
            return Err(ApiErr::BadRequest(format!(
                "{} is built in: it appears by itself once one of your computers can run it",
                req.kind.label()
            )));
        }
        let settings = sb::normalize_settings(req.kind, req.settings)?;
        sb::check_route(&self.state, &req.route).await?;
        Self::check_secret_names(req.kind, req.secrets.keys().cloned())?;
        let secrets: BTreeMap<String, String> = req
            .secrets
            .into_iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .collect();
        let id = uuid::Uuid::now_v7().to_string();
        let row = BackendRow {
            sealed_secrets: sb::seal_secrets(&self.state, &id, &secrets)?,
            secret_names: secrets.keys().cloned().collect(),
            id,
            name: name.to_owned(),
            kind: req.kind,
            route: req.route,
            settings,
            created_at: now_ms(),
        };
        db::sandboxes::upsert(&self.state.db, &row).await?;
        self.backends_changed(&[route_node(&row.route)]).await;
        self.sandbox_backend(&row.id).await
    }

    pub async fn update_sandbox_backend(
        &self,
        id: &str,
        req: UpdateSandboxBackendRequest,
    ) -> ApiResult<BackendView> {
        let mut row = self.configured(id).await?;
        let old_route = route_node(&row.route);
        if let Some(name) = req.name {
            let name = name.trim();
            if name.is_empty() {
                return Err(ApiErr::BadRequest("name must not be empty".into()));
            }
            row.name = name.to_owned();
        }
        if let Some(route) = req.route {
            sb::check_route(&self.state, &route).await?;
            row.route = route;
        }
        if let Some(settings) = req.settings {
            row.settings = sb::normalize_settings(row.kind, settings)?;
        }
        if !req.secrets.is_empty() {
            Self::check_secret_names(row.kind, req.secrets.keys().cloned())?;
            let mut secrets = sb::open_secrets(&self.state, &row).unwrap_or_default();
            for (k, v) in req.secrets {
                match v.filter(|v| !v.trim().is_empty()) {
                    Some(v) => secrets.insert(k, v),
                    None => secrets.remove(&k),
                };
            }
            row.sealed_secrets = sb::seal_secrets(&self.state, &row.id, &secrets)?;
            row.secret_names = secrets.keys().cloned().collect();
        }
        db::sandboxes::upsert(&self.state.db, &row).await?;
        self.backends_changed(&[old_route, route_node(&row.route)])
            .await;
        self.sandbox_backend(&row.id).await
    }

    pub async fn delete_sandbox_backend(&self, id: &str) -> ApiResult<BackendView> {
        let row = self.configured(id).await?;
        let view = self.sandbox_backend(id).await?;
        let n = db::nodes::count_for_backend(&self.state.db, id).await?;
        if n > 0 {
            return Err(ApiErr::Conflict(format!(
                "{} still has {n} sandbox{}: destroy {} first",
                row.name,
                if n == 1 { "" } else { "es" },
                if n == 1 { "it" } else { "them" }
            )));
        }
        db::sandboxes::delete(&self.state.db, id).await?;
        self.backends_changed(&[route_node(&row.route)]).await;
        Ok(view)
    }

    /// Probe now, ignoring what was remembered.
    pub async fn test_sandbox_backend(&self, id: &str) -> ApiResult<BackendTestResult> {
        sb::forget_probe(id);
        let backend = match self.open_backend(id).await {
            Ok((b, _)) => b,
            Err(ApiErr::Conflict(reason)) | Err(ApiErr::NodeOffline(reason)) => {
                return Ok(BackendTestResult {
                    ok: false,
                    reason: Some(reason),
                    capabilities: SandboxCapabilities::default(),
                });
            }
            Err(e) => return Err(e),
        };
        let r = sb::probe(id, backend.as_ref()).await;
        self.state.emit(ServerEvent::SandboxBackendsChanged);
        Ok(match r {
            Ok(capabilities) => BackendTestResult {
                ok: true,
                reason: None,
                capabilities,
            },
            Err(p) => BackendTestResult {
                ok: false,
                reason: Some(p.reason),
                capabilities: SandboxCapabilities::default(),
            },
        })
    }

    async fn configured(&self, id: &str) -> ApiResult<BackendRow> {
        if parse_built_in_id(id).is_some() {
            return Err(ApiErr::BadRequest(
                "built-in backends come from their computer and can't be changed here".into(),
            ));
        }
        db::sandboxes::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))
    }

    /// The backend, and the computer it runs on (built-in ones).
    async fn open_backend(&self, id: &str) -> ApiResult<(Arc<dyn SandboxBackend>, Option<NodeId>)> {
        if let Some((node_id, kind)) = parse_built_in_id(id) {
            let node = db::nodes::get(&self.state.db, node_id)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))?;
            let e = node
                .capabilities
                .built_in
                .iter()
                .find(|e| e.kind == kind)
                .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))?;
            if !e.available {
                return Err(ApiErr::Conflict(e.detail.clone()));
            }
            let online = matches!(node.status, NodeStatus::Online | NodeStatus::Draining);
            return Ok((
                Arc::new(BuiltInBackend {
                    host: node_id,
                    kind,
                    caps: e.capabilities,
                    dispatch: self.dispatch.clone(),
                    online,
                }),
                Some(node_id),
            ));
        }
        let row = self.configured(id).await?;
        Ok((sb::open_configured(&self.state, &row)?, None))
    }

    async fn guest_url_for(&self, id: &str) -> ApiResult<String> {
        let hub_url = match parse_built_in_id(id) {
            Some(_) => None,
            None => sb::backend_hub_url(&self.configured(id).await?),
        };
        Ok(sb::guest_url(&self.state, hub_url.as_deref())?)
    }

    /// Tell the route nodes what they forward to now.
    async fn backends_changed(&self, nodes: &[Option<NodeId>]) {
        sb::forget_all_probes();
        for id in nodes.iter().flatten() {
            if let Ok(targets) = sb::forward_targets(&self.state, *id).await {
                let _ = self
                    .dispatch
                    .request(*id, HubRequest::ForwardTargets { targets })
                    .await;
            }
        }
        self.state.emit(ServerEvent::SandboxBackendsChanged);
    }

    /// `POST /sandbox-backends/{id}/provision`: make a sandbox. Takes minutes.
    pub async fn provision_sandbox(
        &self,
        backend_id: &str,
        req: ProvisionSandboxRequest,
    ) -> ApiResult<Node> {
        let db = &self.state.db;
        let name = req.name.trim().to_owned();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        let (backend, host) = self.open_backend(backend_id).await?;
        let caps = backend.probe().await?;
        if req.vm && !caps.vms {
            return Err(ApiErr::BadRequest(
                "this backend can't make virtual machines".into(),
            ));
        }
        let hub_url = self.guest_url_for(backend_id).await?;
        let jt = self.mint_join_token(&name, host).await?;
        let (git_name, git_email) = sb::guest::git_identity().await;
        let guest = GuestBootstrap {
            hub_url,
            hub_endpoint_id: jt.hub_endpoint_id.clone(),
            join_token: jt.token.clone(),
            name: name.clone(),
            git_name,
            git_email,
        };
        guest.env_vars().map_err(ApiErr::BadRequest)?;
        let child = Node {
            id: jt.node_id,
            parent_node_id: host,
            name: name.clone(),
            endpoint_id: None,
            isolation_tier: IsolationTier::Sandboxed,
            capabilities: NodeCapabilities::default(),
            sandbox_backend: Some(backend_id.to_owned()),
            provider_instance: None,
            status: NodeStatus::Provisioning,
            last_seen_at: now_ms(),
        };
        db::nodes::upsert(db, &child).await?;
        self.emit_node(child.id).await;
        self.state.emit(ServerEvent::SandboxBackendsChanged);
        let spec = CreateSpec {
            child: child.id,
            name,
            template: req.template,
            vm: req.vm,
            guest,
        };
        match backend.create(&spec).await {
            Ok(instance) => {
                db::nodes::set_provider_instance(db, child.id, Some(&instance)).await?;
                self.emit_node(child.id).await;
            }
            Err(e) => {
                db::join_tokens::delete_for_node(db, child.id).await?;
                db::nodes::delete(db, child.id).await?;
                self.state
                    .emit(ServerEvent::NodeRemoved { node_id: child.id });
                self.state.emit(ServerEvent::SandboxBackendsChanged);
                return Err(ApiErr::Conflict(format!(
                    "making the sandbox failed: {e:#}"
                )));
            }
        }
        db::nodes::get(db, child.id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {}", child.id)))
    }

    /// Destroy the instance of a sandbox with the backend that made it.
    pub(super) async fn destroy_instance(&self, node: &Node) -> ApiResult<()> {
        let (Some(backend), Some(instance)) = (&node.sandbox_backend, &node.provider_instance)
        else {
            return Ok(());
        };
        let (b, _) = self.open_backend(backend).await?;
        b.destroy(instance)
            .await
            .map_err(|e| ApiErr::Conflict(format!("destroy failed: {e:#}")))
    }
}

fn route_node(r: &BackendRoute) -> Option<NodeId> {
    match r {
        BackendRoute::ViaNode { node_id, .. } => Some(*node_id),
        BackendRoute::Direct => None,
    }
}
