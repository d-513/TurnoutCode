//! Sandbox backends as the scheduler sees them (`crate::sandboxes`): list, configure, test,
//! provision, start/stop, project-scoped auto-resolution and destroy. Built-in backends (run by
//! a node's executor role) are wrapped in [`BuiltInBackend`], so the rest only ever talks to a
//! [`SandboxBackend`].

use super::{Dispatch, Scheduler};
use crate::{
    db::{self, sandboxes::BackendRow},
    error::{ApiErr, ApiResult},
    sandboxes::{self as sb, CreateSpec, Problem, SandboxBackend},
};
use std::{collections::BTreeMap, sync::Arc};
use turnout_protocol::{
    events::{NoticeLevel, ServerEvent},
    ids::{NodeId, ProjectId, UserId},
    model::{IsolationTier, Node, NodeCapabilities, NodeStatus},
    now_ms,
    rpc::{DaemonResponse, HubRequest, InstanceOp},
    sandboxes::{
        BackendFamily, BackendRoute, BackendStatus, BackendTestResult, CreateSandboxBackendRequest,
        FirecrackerSettings, GuestBootstrap, OciSettings, ProvisionSandboxRequest,
        SandboxBackend as BackendView, SandboxBackendKind, SandboxCapabilities, TartSettings,
        UpdateSandboxBackendRequest, built_in_id, parse_built_in_id, sanitize_label,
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
            vm: spec.vm.unwrap_or(matches!(
                self.kind,
                SandboxBackendKind::Firecracker | SandboxBackendKind::Tart
            )),
            guest: spec.guest.clone(),
            cpus: spec.cpus,
            mem_mib: spec.mem_mib,
            network: spec.network.clone(),
        };
        match self.dispatch.request(self.host, req).await {
            Ok(DaemonResponse::Provisioned { instance }) => Ok(instance),
            Ok(other) => anyhow::bail!("unexpected answer {other:?}"),
            Err(e) => anyhow::bail!("{}", e.message),
        }
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        self.op(instance, InstanceOp::Start).await.map(|_| ())
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        self.op(instance, InstanceOp::Stop).await.map(|_| ())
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

/// Prepared sandbox row + spec ready to invoke `backend.create`.
struct PreparedSandbox {
    owner: Option<UserId>,
    backend: Arc<dyn SandboxBackend>,
    child: Node,
    spec: CreateSpec,
}

impl Scheduler {
    /// Verify `owner` owns `backend_id` (connected backend or built-in backend on one of their nodes).
    pub async fn ensure_backend_owned(&self, owner: UserId, id: &str) -> ApiResult<()> {
        if let Some((node_id, kind)) = parse_built_in_id(id) {
            let node = db::nodes::get_owned(&self.state.db, node_id, owner)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))?;
            if !node.capabilities.built_in.iter().any(|e| e.kind == kind) {
                return Err(ApiErr::NotFound(format!("sandbox backend {id}")));
            }
            return Ok(());
        }
        db::sandboxes::get_owned(&self.state.db, id, owner)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))?;
        Ok(())
    }

    /// Every backend owned by `owner`: connected ones (probed, at most every 30 s) and built-in
    /// ones of `owner`'s computers.
    pub async fn sandbox_backends_for(&self, owner: UserId) -> ApiResult<Vec<BackendView>> {
        let state = &self.state;
        let rows = db::sandboxes::list_for_user(&state.db, owner).await?;
        let overrides = db::sandboxes::list_built_in_settings_for_user(&state.db, owner).await?;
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
        for node in db::nodes::list_for_user(&state.db, owner).await? {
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
                let settings = overrides
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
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
                    settings,
                    secrets_set: Vec::new(),
                    created_at: 0,
                });
            }
        }
        Ok(out)
    }

    pub async fn sandbox_backend_for(&self, owner: UserId, id: &str) -> ApiResult<BackendView> {
        self.sandbox_backends_for(owner)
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

    async fn check_route_owned(&self, owner: UserId, route: &BackendRoute) -> ApiResult<()> {
        if let BackendRoute::ViaNode { node_id, .. } = route
            && db::nodes::get_owned(&self.state.db, *node_id, owner)
                .await?
                .is_none()
        {
            return Err(ApiErr::NotFound(format!("node {node_id}")));
        }
        sb::check_route(&self.state, route).await
    }

    pub async fn create_sandbox_backend_for(
        &self,
        owner: UserId,
        req: CreateSandboxBackendRequest,
    ) -> ApiResult<BackendView> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        if !req.kind.supports_connected() {
            return Err(ApiErr::BadRequest(format!(
                "{} is built in: it appears by itself once one of your computers can run it",
                req.kind.label()
            )));
        }
        let settings = sb::normalize_settings(req.kind, req.settings)?;
        self.check_route_owned(owner, &req.route).await?;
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
            owner_user_id: Some(owner),
            name: name.to_owned(),
            kind: req.kind,
            route: req.route,
            settings,
            created_at: now_ms(),
        };
        db::sandboxes::upsert(&self.state.db, &row).await?;
        self.backends_changed(Some(owner), &[route_node(&row.route)])
            .await;
        self.sandbox_backend_for(owner, &row.id).await
    }

    pub async fn update_sandbox_backend_for(
        &self,
        owner: UserId,
        id: &str,
        req: UpdateSandboxBackendRequest,
    ) -> ApiResult<BackendView> {
        // Built-in backends store Hub-side setting overrides (`hub_url`, `image`, limits).
        if let Some((node_id, kind)) = parse_built_in_id(id) {
            let node = db::nodes::get_owned(&self.state.db, node_id, owner)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))?;
            if !node.capabilities.built_in.iter().any(|e| e.kind == kind) {
                return Err(ApiErr::NotFound(format!("sandbox backend {id}")));
            }
            if req.name.is_some() || req.route.is_some() || !req.secrets.is_empty() {
                return Err(ApiErr::BadRequest(
                    "built-in backends only accept settings overrides (hub_url, image, limits)"
                        .into(),
                ));
            }
            if let Some(settings) = req.settings {
                let normalized = sb::normalize_settings(kind, settings)?;
                db::sandboxes::upsert_built_in_settings(
                    &self.state.db,
                    Some(owner),
                    id,
                    &normalized,
                    now_ms(),
                )
                .await?;
            }
            self.backends_changed(Some(owner), &[]).await;
            return self.sandbox_backend_for(owner, id).await;
        }
        let mut row = self.configured_owned(owner, id).await?;
        let old_route = route_node(&row.route);
        if let Some(name) = req.name {
            let name = name.trim();
            if name.is_empty() {
                return Err(ApiErr::BadRequest("name must not be empty".into()));
            }
            row.name = name.to_owned();
        }
        if let Some(route) = req.route {
            self.check_route_owned(owner, &route).await?;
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
        self.backends_changed(Some(owner), &[old_route, route_node(&row.route)])
            .await;
        self.sandbox_backend_for(owner, &row.id).await
    }

    pub async fn delete_sandbox_backend_for(
        &self,
        owner: UserId,
        id: &str,
    ) -> ApiResult<BackendView> {
        let row = self.configured_owned(owner, id).await?;
        let view = self.sandbox_backend_for(owner, id).await?;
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
        self.backends_changed(Some(owner), &[route_node(&row.route)])
            .await;
        Ok(view)
    }

    /// Probe now, ignoring what was remembered.
    pub async fn test_sandbox_backend_for(
        &self,
        owner: UserId,
        id: &str,
    ) -> ApiResult<BackendTestResult> {
        self.ensure_backend_owned(owner, id).await?;
        sb::forget_probe(id);
        let backend = match self.open_backend(id).await {
            Ok((b, _, _)) => b,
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
        self.state
            .emit_to(owner, ServerEvent::SandboxBackendsChanged);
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

    async fn configured_owned(&self, owner: UserId, id: &str) -> ApiResult<BackendRow> {
        if parse_built_in_id(id).is_some() {
            return Err(ApiErr::BadRequest(
                "built-in backends come from their computer and can't be deleted here".into(),
            ));
        }
        db::sandboxes::get_owned(&self.state.db, id, owner)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))
    }

    async fn configured(&self, id: &str) -> ApiResult<BackendRow> {
        if parse_built_in_id(id).is_some() {
            return Err(ApiErr::BadRequest(
                "built-in backends come from their computer and can't be deleted here".into(),
            ));
        }
        db::sandboxes::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("sandbox backend {id}")))
    }

    /// The backend, the host computer (built-in ones), and the stored settings JSON.
    async fn open_backend(
        &self,
        id: &str,
    ) -> ApiResult<(Arc<dyn SandboxBackend>, Option<NodeId>, serde_json::Value)> {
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
            let settings = db::sandboxes::get_built_in_settings(&self.state.db, id)
                .await?
                .unwrap_or_else(|| serde_json::json!({}));
            return Ok((
                Arc::new(BuiltInBackend {
                    host: node_id,
                    kind,
                    caps: e.capabilities,
                    dispatch: self.dispatch.clone(),
                    online,
                }),
                Some(node_id),
                settings,
            ));
        }
        let row = self.configured(id).await?;
        let settings = row.settings.clone();
        Ok((sb::open_configured(&self.state, &row)?, None, settings))
    }

    async fn guest_url_for(
        &self,
        kind: SandboxBackendKind,
        is_direct_or_local: bool,
        settings: &serde_json::Value,
    ) -> ApiResult<String> {
        let backend_hub_url = sb::hub_url_from_settings(settings);
        let allow_loopback = matches!(kind, SandboxBackendKind::Oci | SandboxBackendKind::Tart)
            && is_direct_or_local;
        Ok(sb::guest_url(&self.state, backend_hub_url.as_deref(), allow_loopback).await?)
    }

    /// Tell the route nodes what they forward to now.
    async fn backends_changed(&self, owner: Option<UserId>, nodes: &[Option<NodeId>]) {
        sb::forget_all_probes();
        for id in nodes.iter().flatten() {
            if let Ok(targets) = sb::forward_targets(&self.state, *id).await {
                let _ = self
                    .dispatch
                    .request(*id, HubRequest::ForwardTargets { targets })
                    .await;
            }
        }
        self.state
            .emit_opt(owner, ServerEvent::SandboxBackendsChanged);
    }

    /// Choose an opinionated name for a project-scoped sandbox: `<project-slug>`, then
    /// `<project-slug>-2`, `<project-slug>-3`, ...
    async fn default_project_sandbox_name(
        &self,
        project_id: ProjectId,
        backend_id: &str,
    ) -> ApiResult<String> {
        let project = db::projects::get(&self.state.db, project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        let existing =
            db::nodes::list_for_project_backend(&self.state.db, project_id, backend_id).await?;
        let base = {
            let s = sanitize_label(&project.name);
            if s.is_empty() { "sandbox".into() } else { s }
        };
        if !existing.iter().any(|n| n.name == base) {
            return Ok(base);
        }
        for i in 2..=999 {
            let candidate = format!("{base}-{i}");
            if !existing.iter().any(|n| n.name == candidate) {
                return Ok(candidate);
            }
        }
        Ok(format!("{base}-{}", now_ms() % 10_000))
    }

    async fn prepare_sandbox(
        &self,
        owner: UserId,
        backend_id: &str,
        req: ProvisionSandboxRequest,
    ) -> ApiResult<PreparedSandbox> {
        let db = &self.state.db;
        self.ensure_backend_owned(owner, backend_id).await?;
        if let Some(pid) = req.project_id
            && !db::projects::is_owned(db, pid, owner).await?
        {
            return Err(ApiErr::NotFound(format!("project {pid}")));
        }
        let name = match req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => n.to_owned(),
            None => match req.project_id {
                Some(pid) => self.default_project_sandbox_name(pid, backend_id).await?,
                None => return Err(ApiErr::BadRequest("name must not be empty".into())),
            },
        };
        let (backend, host, settings) = self.open_backend(backend_id).await?;
        let caps = backend.probe().await?;
        if req.vm == Some(true) && !caps.vms {
            return Err(ApiErr::BadRequest(
                "this backend can't make virtual machines".into(),
            ));
        }
        if req.vm == Some(false) && !caps.containers {
            return Err(ApiErr::BadRequest(
                "this backend can't make containers".into(),
            ));
        }
        let kind = backend.kind();
        // Resolve effective VM flag: explicit request wins; otherwise if server supports only one
        // mode, pick it; if Incus supports both, `None` lets `IncusSettings.default_vm` decide.
        let vm = match req.vm {
            Some(v) => Some(v),
            None if caps.vms && !caps.containers => Some(true),
            None if caps.containers && !caps.vms => Some(false),
            None => None,
        };
        let is_direct_or_local = match parse_built_in_id(backend_id) {
            Some(_) => true,
            None => matches!(
                self.configured(backend_id).await?.route,
                BackendRoute::Direct
            ),
        };
        let hub_url = self
            .guest_url_for(kind, is_direct_or_local, &settings)
            .await?;
        let jt = self.mint_join_token_for(owner, &name, host).await?;
        let (git_name, git_email) = sb::guest::git_identity(&self.state).await;
        let guest = GuestBootstrap {
            hub_url,
            hub_endpoint_id: jt.hub_endpoint_id.clone(),
            join_token: jt.token.clone(),
            name: name.clone(),
            git_name,
            git_email,
        };
        guest.env_vars().map_err(ApiErr::BadRequest)?;

        // Merge Hub-stored built-in overrides (image/rootfs, cpus, mem_mib, network).
        let (mut template, mut cpus, mut mem_mib, mut network) = (
            req.template.filter(|t| !t.trim().is_empty()),
            None,
            None,
            None,
        );
        if host.is_some() {
            match kind {
                SandboxBackendKind::Oci => {
                    if let Ok(s) = serde_json::from_value::<OciSettings>(settings) {
                        if template.is_none() {
                            template = s.image.filter(|i| !i.trim().is_empty());
                        }
                        cpus = s.cpus;
                        mem_mib = s.mem_mib;
                        network = s.network.filter(|n| !n.trim().is_empty());
                    }
                }
                SandboxBackendKind::Firecracker => {
                    if let Ok(s) = serde_json::from_value::<FirecrackerSettings>(settings)
                        && template.is_none()
                    {
                        template = s.rootfs.filter(|r| !r.trim().is_empty());
                    }
                }
                SandboxBackendKind::Tart => {
                    if let Ok(s) = serde_json::from_value::<TartSettings>(settings) {
                        if template.is_none() {
                            template = s.image.filter(|i| !i.trim().is_empty());
                        }
                        cpus = s.cpus;
                        mem_mib = s.mem_mib;
                    }
                }
                SandboxBackendKind::Incus => {}
            }
        }

        let child = Node {
            id: jt.node_id,
            parent_node_id: host,
            name: name.clone(),
            endpoint_id: None,
            isolation_tier: IsolationTier::Sandboxed,
            capabilities: NodeCapabilities::default(),
            sandbox_backend: Some(backend_id.to_owned()),
            provider_instance: None,
            project_id: req.project_id,
            status: NodeStatus::Provisioning,
            last_seen_at: now_ms(),
        };
        db::nodes::upsert(db, Some(owner), &child).await?;
        self.state.remember_node_owner(child.id, owner);
        self.emit_node(child.id).await;
        self.state
            .emit_to(owner, ServerEvent::SandboxBackendsChanged);
        let spec = CreateSpec {
            child: child.id,
            name,
            template,
            vm,
            guest,
            cpus,
            mem_mib,
            network,
        };
        Ok(PreparedSandbox {
            owner: Some(owner),
            backend,
            child,
            spec,
        })
    }

    async fn run_create(&self, prep: PreparedSandbox) -> ApiResult<Node> {
        let db = &self.state.db;
        match prep.backend.create(&prep.spec).await {
            Ok(instance) => {
                db::nodes::set_provider_instance(db, prep.child.id, Some(&instance)).await?;
                self.emit_node(prep.child.id).await;
            }
            Err(e) => {
                db::join_tokens::delete_for_node(db, prep.child.id).await?;
                db::nodes::delete(db, prep.child.id).await?;
                self.state.forget_node_owner(prep.child.id);
                self.state.emit_opt(
                    prep.owner,
                    ServerEvent::NodeRemoved {
                        node_id: prep.child.id,
                    },
                );
                self.state
                    .emit_opt(prep.owner, ServerEvent::SandboxBackendsChanged);
                return Err(ApiErr::Conflict(format!(
                    "making the sandbox failed: {e:#}"
                )));
            }
        }
        db::nodes::get(db, prep.child.id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {}", prep.child.id)))
    }

    /// `POST /sandbox-backends/{id}/provision`: make a sandbox. Takes minutes.
    pub async fn provision_sandbox_for(
        &self,
        owner: UserId,
        backend_id: &str,
        req: ProvisionSandboxRequest,
    ) -> ApiResult<Node> {
        let prep = self.prepare_sandbox(owner, backend_id, req).await?;
        self.run_create(prep).await
    }

    /// Resolve a project's sandbox on `backend_id`: reuses an online or provisioning sandbox,
    /// restarts a stopped one, or auto-provisions a new one in the background so chat creation
    /// returns immediately.
    pub async fn ensure_project_sandbox(
        &self,
        project_id: ProjectId,
        backend_id: &str,
    ) -> ApiResult<Node> {
        let owner = self
            .state
            .project_owner(project_id)
            .await
            .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
        self.ensure_backend_owned(owner, backend_id).await?;
        let existing =
            db::nodes::list_for_project_backend(&self.state.db, project_id, backend_id).await?;
        if let Some(online) = existing.iter().find(|n| n.status == NodeStatus::Online) {
            return Ok(online.clone());
        }
        if let Some(prov) = existing
            .iter()
            .find(|n| n.status == NodeStatus::Provisioning)
        {
            return Ok(prov.clone());
        }
        if let Some(stopped) = existing
            .iter()
            .find(|n| n.status == NodeStatus::Offline && n.provider_instance.is_some())
        {
            let node = stopped.clone();
            let (backend, _, _) = self.open_backend(backend_id).await?;
            let instance = node.provider_instance.clone().unwrap_or_default();
            db::nodes::set_status(&self.state.db, node.id, NodeStatus::Provisioning, now_ms())
                .await?;
            self.emit_node(node.id).await;
            let sched = self.clone();
            let nid = node.id;
            let name = node.name.clone();
            tokio::spawn(async move {
                if let Err(e) = backend.start(&instance).await {
                    tracing::warn!(node_id = %nid, error = %e, "starting stopped sandbox failed");
                    let _ =
                        db::nodes::set_status(&sched.state.db, nid, NodeStatus::Offline, now_ms())
                            .await;
                    sched.emit_node(nid).await;
                    sched.notice_for(
                        owner,
                        NoticeLevel::Error,
                        format!("Starting sandbox {name} failed: {e:#}"),
                    );
                }
            });
            return db::nodes::get(&self.state.db, node.id)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("node {}", node.id)));
        }

        // Auto-provision one sandbox for this project on this provider.
        let prep = self
            .prepare_sandbox(
                owner,
                backend_id,
                ProvisionSandboxRequest {
                    name: None,
                    project_id: Some(project_id),
                    template: None,
                    vm: None,
                },
            )
            .await?;
        let child = prep.child.clone();
        let sched = self.clone();
        tokio::spawn(async move {
            let name = prep.child.name.clone();
            if let Err(e) = sched.run_create(prep).await {
                tracing::warn!(sandbox = %name, error = %e, "auto-provisioning sandbox failed");
                sched.notice_for(
                    owner,
                    NoticeLevel::Error,
                    format!("Creating sandbox {name} failed: {e}"),
                );
            }
        });
        Ok(child)
    }

    /// `POST /nodes/{id}/start`: start a stopped sandbox instance.
    pub async fn start_sandbox(&self, id: NodeId) -> ApiResult<Node> {
        let node = db::nodes::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
        let (Some(backend_id), Some(instance)) = (&node.sandbox_backend, &node.provider_instance)
        else {
            return Err(ApiErr::BadRequest(
                "only provisioned sandboxes can be started from here".into(),
            ));
        };
        if node.status == NodeStatus::Online {
            return Ok(node);
        }
        let (backend, _, _) = self.open_backend(backend_id).await?;
        db::nodes::set_status(&self.state.db, id, NodeStatus::Provisioning, now_ms()).await?;
        self.emit_node(id).await;
        if let Err(e) = backend.start(instance).await {
            db::nodes::set_status(&self.state.db, id, NodeStatus::Offline, now_ms()).await?;
            self.emit_node(id).await;
            return Err(ApiErr::Conflict(format!("start failed: {e:#}")));
        }
        db::nodes::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))
    }

    /// `POST /nodes/{id}/stop`: stop a running sandbox instance without destroying it.
    pub async fn stop_sandbox(&self, id: NodeId) -> ApiResult<Node> {
        let node = db::nodes::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
        let (Some(backend_id), Some(instance)) = (&node.sandbox_backend, &node.provider_instance)
        else {
            return Err(ApiErr::BadRequest(
                "only provisioned sandboxes can be stopped from here".into(),
            ));
        };
        let (backend, _, _) = self.open_backend(backend_id).await?;
        backend
            .stop(instance)
            .await
            .map_err(|e| ApiErr::Conflict(format!("stop failed: {e:#}")))?;
        db::nodes::set_status(&self.state.db, id, NodeStatus::Offline, now_ms()).await?;
        self.emit_node(id).await;
        db::nodes::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))
    }

    /// Destroy the instance of a sandbox with the backend that made it.
    pub(super) async fn destroy_instance(&self, node: &Node) -> ApiResult<()> {
        let (Some(backend), Some(instance)) = (&node.sandbox_backend, &node.provider_instance)
        else {
            return Ok(());
        };
        let (b, _, _) = self.open_backend(backend).await?;
        b.destroy(instance)
            .await
            .map_err(|e| ApiErr::Conflict(format!("destroy failed: {e:#}")))
    }

    /// Auto-stop online sandboxes that have had no active chats, terminals, or app runs for at
    /// least `sandbox_idle_stop_mins` minutes. Returns the node IDs stopped in this pass.
    pub async fn stop_idle_sandboxes(&self, now: i64) -> anyhow::Result<Vec<NodeId>> {
        let mins = crate::settings::sandbox_idle_stop_mins(&self.state).await;
        if mins == 0 {
            self.sandbox_idle.lock().unwrap().clear();
            return Ok(Vec::new());
        }
        let threshold_ms = i64::from(mins) * 60_000;
        let online = db::nodes::list_by_status(&self.state.db, NodeStatus::Online).await?;
        let mut live_sandboxes: std::collections::HashSet<NodeId> =
            std::collections::HashSet::new();
        let mut to_stop = Vec::new();
        for node in online {
            if node.isolation_tier != IsolationTier::Sandboxed
                || node.sandbox_backend.is_none()
                || node.provider_instance.is_none()
            {
                continue;
            }
            live_sandboxes.insert(node.id);
            let busy = self.sandbox_is_busy(node.id).await?;
            let mut idle = self.sandbox_idle.lock().unwrap();
            if busy {
                idle.remove(&node.id);
            } else {
                let since = *idle.entry(node.id).or_insert(now);
                if now.saturating_sub(since) >= threshold_ms {
                    idle.remove(&node.id);
                    to_stop.push(node.id);
                }
            }
        }
        self.sandbox_idle
            .lock()
            .unwrap()
            .retain(|id, _| live_sandboxes.contains(id));

        let mut stopped = Vec::new();
        for id in to_stop {
            match self.stop_sandbox(id).await {
                Ok(n) => {
                    tracing::info!(node = %id, name = %n.name, idle_mins = mins, "auto-stopped idle sandbox");
                    stopped.push(id);
                }
                Err(e) => {
                    tracing::warn!(node = %id, error = %e, "auto-stopping idle sandbox failed");
                }
            }
        }
        Ok(stopped)
    }

    async fn sandbox_is_busy(&self, node_id: NodeId) -> Result<bool, sqlx::Error> {
        if self.state.terminals.has_live_on_node(node_id)
            || self.state.apps.has_live_on_node(node_id)
        {
            return Ok(true);
        }
        let id = node_id.to_string();
        let active_blocks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM blocks \
             WHERE target_node_id = ? AND status IN ('queued', 'running', 'waiting_input')",
        )
        .bind(&id)
        .fetch_one(&self.state.db)
        .await?;
        if active_blocks > 0 {
            return Ok(true);
        }
        let active_holds: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM branch_leases l \
             JOIN lease_holds h ON h.project_id = l.project_id AND h.branch = l.branch \
             WHERE l.holder_node_id = ?",
        )
        .bind(&id)
        .fetch_one(&self.state.db)
        .await?;
        Ok(active_holds > 0)
    }
}

fn route_node(r: &BackendRoute) -> Option<NodeId> {
    match r {
        BackendRoute::ViaNode { node_id, .. } => Some(*node_id),
        BackendRoute::Direct => None,
    }
}
