# AGENTS.md — Turnout Code V1

> **RULE FOR ALL AGENTS: You MUST update this `AGENTS.md` whenever you add or modify a core
> module, API route, wire/RPC message, DB schema/migration, env var, or build/Makefile command,
> so future agents can browse the architecture without re-reading the code.** Keep entries
> short; link to files rather than duplicating them.

Authoritative product spec: [`docs/V1_Blueprint.md`](docs/V1_Blueprint.md). If this file and the
blueprint disagree on *product behavior*, the blueprint wins; for *implementation layout*
this file wins.

---

## 1. What Turnout Code V1 is

A **single-user, self-hosted coding-agent control plane** that decouples **state** (chats,
diffs, dirty files, branch graph, PRs) from **compute** (local PC, servers, Incus, Proxmox,
Firecracker). You can switch branches, CLI agents (Claude Code, Codex, Gemini, local
models via ACP), machines, and devices (desktop ↔ mobile PWA) without losing state.

```
 Desktop (Tauri v2) ─┐                                   ┌─ turnoutd (laptop: runner+provider)
 Mobile PWA ─────────┼─ HTTP/JSON + WS ─▶  Hub  ◀─ iroh QUIC (outbound from nodes) ─┼─ turnoutd (Proxmox host: provider)
 Browser / CLI ──────┘   /api/v1          (axum,         ALPN turnout/rpc/1         └─ turnoutd (child VM: runner, sandboxed)
                                           sqlx SQLite,
                                           bare Git, BLAKE3 vault, GitHub sync, scheduler)
```

* **Hub** (`crates/hub`, bin `turnout-hub`): owns SQLite state, bare Git mirrors
  (`<data_dir>/repos/<project-id>.git`), the BLAKE3 CAS vault (`<data_dir>/vault`), GitHub
  sync (octocrab), DAG + branch-lease scheduler, and HTTP/WS API + reverse proxy.
* **Node daemon** (`crates/daemon`, bin `turnoutd`): `runner` role (workspaces, Git/CAS
  sync, ACP harnesses, PTYs, tunnels) + `provider` role (`ComputeProvider` for
  Incus/Proxmox/Firecracker). Always dials **out** to the Hub over iroh.
* **Block**: the one unit of work (`chat | task | plan | merge`).
* **Two-layer sync**: committed history via Git over iroh (`turnout` remote); dirty working
  tree via BLAKE3 CAS manifests (`seq`, `base_commit`, `files`, `deleted`, `env_files`).
* **Scheduler**: Layer 1 DAG (`block_dependencies`), Layer 2 `(project, branch)` leases with
  `lease_epoch` fencing tokens, FIFO `lease_queue`, offline reconciliation/quarantine.

Out of scope for V1: multi-user/RBAC, extension system, push notifications.

## 2. Tech stack

| Area | Choice (pinned in root `Cargo.toml` `[workspace.dependencies]`) |
|---|---|
| Language | Rust 2024 edition, rust-version 1.95 |
| Transport | `iroh` 1.x (QUIC, `EndpointId`), `postcard` framing |
| API | `axum` 0.8 (+ws), `tower-http` 0.6, `specta` 2.0.0-rc.29 + `specta-typescript`/`specta-serde` 0.0.16 → `apps/web/src/bindings.ts` |
| DB | `sqlx` 0.8 SQLite (WAL, FK on), migrations in `migrations/` (sqlx-cli 0.8.6 on host) |
| Agents | `agent-client-protocol` 5.x with `process` feature (replaces stale `agent-client-protocol-tokio` 0.11, which pins ACP 0.11) |
| GitHub | `octocrab` 0.55 |
| Git/CAS | system `git` via `tokio::process`, `blake3`, `notify` |
| PTY | `portable-pty` 0.9 |
| Providers | `incus-client` 0.1 (rustls), `reqwest` 0.12 (Proxmox), Firecracker+Jailer (CLI) |
| Desktop | Tauri **v2** (`tauri = "2"`; crates.io latest is a v3 alpha — do not upgrade) |
| Web | React 19, TypeScript 7, Vite 8, Tailwind CSS 4 (`@tailwindcss/vite`), `@xterm/xterm` 6, vitest; pnpm 11 |

## 3. Repository layout

```text
TurnoutCode/
├── AGENTS.md / CLAUDE.md      # this file (CLAUDE.md just imports it)
├── Makefile                   # all build/run/test commands (make help)
├── Cargo.toml / Cargo.lock    # Rust workspace; desktop excluded from default-members
├── .env.example / .env        # dev config + credentials (.env gitignored)
├── docs/V1_Blueprint.md       # product spec
├── migrations/
│   ├── hub/0001_init.sql            # blueprint §9 schema verbatim (minus PRAGMAs)
│   ├── hub/0002_foundation_aux.sql  # join_tokens, api_sessions, workspaces, github_sync_state, harness_profile_bindings, indexes
│   └── daemon/0001_local_cache.sql  # ~/.turnout/local_cache.db: meta, cached_*, local_leases, local_workspaces, outbox
├── crates/
│   ├── protocol/   # turnout-protocol — SHARED CONTRACTS (see §5)
│   │   ├── src/{ids,model,cas,config,ports,api,events,rpc,framing}.rs
│   │   └── examples/export_bindings.rs   # `make bindings`
│   ├── cas/        # turnout-cas — BlobStore, git-status walker, snapshot, hydrate
│   ├── hub/        # turnout-hub (lib + bin)
│   │   └── src/{main,lib,config,state,error,auth,crypto,ws,proxy}.rs, {api,db,scheduler,transport,git,github}/mod.rs
│   ├── daemon/     # turnout-daemon (lib `turnout_daemon` + bin `turnoutd`)
│   │   └── src/{main,lib,config,identity,local_cache,hub_client,ipc,capabilities}.rs,
│   │       runner/{workspace,acp,cas_sync,git_proxy,pty,tunnels}.rs, provider/{mod,incus,proxmox,firecracker}.rs
│   ├── cli/        # turnout-cli (bin `turnout`) — thin Hub API client
│   └── desktop/    # turnout-desktop — Tauri v2 (tauri.conf.json, capabilities/, icons/)
└── apps/web/       # React PWA + desktop UI (Vite)
    └── src/{main.tsx,App.tsx,index.css,bindings.ts(generated),api/{client,ws}.ts,components/,features/}
```

## 4. Build, run, test (always via `make`)

| Command | What it does |
|---|---|
| `make setup` | `env` + `doctor` + `install` + `db` (first run) |
| `make env` | create `.env` from `.env.example` with random secrets (no-op if present) |
| `make doctor` | verify cargo, rustc, git, sqlite3, node, pnpm, sqlx |
| `make db` / `make db-reset` | create + migrate `.dev/hub/hub.db` (needed by sqlx `query!` macros) |
| `make bindings` / `make check-bindings` | regenerate / verify `apps/web/src/bindings.ts` |
| `make build` | `cargo build` (default members) + `pnpm build` |
| `make build-desktop` | web build + `cargo build -p turnout-desktop --release` |
| `make dev` | Hub on `:7878` + Vite on `:5173` (proxies `/api`, incl. WS) |
| `make dev-hub` / `dev-daemon` / `dev-web` / `dev-desktop` | run one component (desktop needs `dev-web`) |
| `make cli ARGS="status"` | run the `turnout` CLI |
| `make test` | `cargo test` + `vitest run` |
| `make lint` | `cargo fmt --check` + `clippy --all-targets -D warnings` + `tsc` + bindings freshness |
| `make fmt` / `make clean` / `make clean-dev` | format / remove build artifacts / wipe `.dev/` |
| `make sqlx-prepare` | refresh `.sqlx/` offline cache (commit it) |

Smoke test: `make dev-hub` then `curl localhost:7878/api/v1/health` or `make cli ARGS=status`.
Dev state lives in `.dev/` (gitignored): `.dev/hub/{hub.db,hub.key,hub.endpoint,repos/,vault/}`,
`.dev/daemon/` (daemon `TURNOUT_HOME`), `.dev/code/` (daemon `TURNOUT_CODE_ROOT`).

Tooling notes: tools come from the host (Nix-managed). If something is missing, use
`nix shell nixpkgs#<pkg>`; never install globally. `cargo tauri` (tauri-cli) is **not**
installed — desktop runs via `cargo run -p turnout-desktop`; bundling is out of Phase 2 scope.

## 5. Shared contracts (`crates/protocol`) — read before coding

| Module | Contract |
|---|---|
| `ids` | UUIDv7 newtypes `ProjectId, NodeId, BlockId, SessionEventId, HarnessProfileId, OpId` (serde = UUID string) |
| `model` | enums stored as snake_case TEXT (`as_str()` / `FromStr`): `IsolationTier, NodeStatus, BlockKind, BlockStatus, PermissionMode, HarnessKind, SessionEventType, PrState, CiStatus, WorkspaceKind, ProviderKind, VisualWeight`; row structs `Project, Node(+NodeCapabilities), BranchLease, CasSnapshotMeta, Block, BlockDependency, SessionEvent(+SessionPayload), GithubPr, HarnessProfileMeta, HarnessProfileSecret, Workspace`. All `*_at` = Unix **ms** (`now_ms()`). |
| `cas` | `BlobHash` (`"blake3:<64hex>"`), `CasManifest` (blueprint §4 JSON shape) |
| `config` | `RepoConfig` = `.turnout.toml` (`setup_cmd`, `check_cmd`, `include_ignored`) |
| `ports` | `port_offset(slot) = 10000 + slot*100`, `port_env(slot)` → `PORT, API_PORT, DB_PORT, TURNOUT_PORT_OFFSET` |
| `api` | `API_PREFIX=/api/v1`, `routes::*` path constants (axum `{param}` syntax), all request/response DTOs, `ApiError` + `error_codes`. **Route table is in the module doc of `api.rs`.** |
| `events` | `ServerEvent` (WS JSON, tagged by `type`) |
| `rpc` | iroh: `ALPN=b"turnout/rpc/1"`; every bi-stream starts with a `StreamHeader` (`Control, Git, BlobPut, BlobGet, Pty, Vnc, Tcp`); control channel `DaemonToHub`/`HubToDaemon` with `Hello/Welcome`, `req_id` request/response, `DaemonEvent`, `DaemonRequest`/`HubResponse`, `HubRequest`/`DaemonResponse`, `StartBlockSpec`, `RpcError` + `rpc_error_codes` (e.g. `stale_epoch`). `Json<T>` wraps serde_json/internally-tagged types inside postcard. |
| `framing` | `write_frame`/`read_frame`: u32 BE length + postcard, max 16 MiB |

Hub-internal seam (`crates/hub/src/state.rs`, frozen): `AppState { config, db, events, nodes: NodeRegistry, repos: RepoStore, vault: BlobStore }` and trait `DaemonHandler` (implemented by `scheduler::Scheduler`, called by `transport`).
Daemon-internal seam (`crates/daemon/src/provider/mod.rs`, frozen): trait `ComputeProvider`, `ProvisionSpec`, `detect()`.
Desktop seam (`crates/daemon/src/lib.rs`): `smart_attach(cfg) -> Attach::{External, InProcess(DaemonHandle)}`.

**Change policy:** additive-only (new variants/fields/types). Never rename/remove. After
changing anything UI-facing, register new types in `turnout_protocol::specta_types()`, run
`make bindings`, commit `bindings.ts`, and update §5 here. Any `i64` exported to TS needs
`#[specta(type = specta_typescript::Number)]`; `serde_json::Value` needs
`#[specta(type = specta_typescript::Unknown)]`.

## 6. Conventions

* SQLite: Hub uses `sqlx::query!`/`query_as!` (compile-time checked; run `make db` first).
  Daemon uses runtime `sqlx::query` (different schema). New Hub tables → new numbered file in
  `migrations/hub/` (never edit applied migrations). PRAGMAs are set in connect options.
* Errors: `anyhow` in binaries/glue, `thiserror` in libraries; Hub API returns `ApiErr` → `ApiError` JSON.
* Logging: `tracing`; `RUST_LOG` from `.env`.
* Git is always the system `git` binary via `tokio::process::Command`.
* Secrets never logged; harness profiles encrypted at rest (ChaCha20-Poly1305, `TURNOUT_SECRET_KEY`).
* Tests: unit tests next to code; Hub DB tests use `db::test_pool()` (in-memory, migrated).
* Gate before committing: `make lint test` must pass.

## 7. Dev credentials & configuration

All in **`.env`** at the repo root (gitignored, `chmod 600`); template with docs in
`.env.example`. Regenerate with `rm .env && make env`.

| Variable | Purpose |
|---|---|
| `TURNOUT_ADMIN_USER` / `TURNOUT_ADMIN_PASSWORD` | single-user Hub login (`POST /api/v1/auth/login`, web UI) |
| `TURNOUT_API_TOKEN` | static bearer token for CLI/curl (`Authorization: Bearer …`) |
| `TURNOUT_SECRET_KEY` | 32-byte hex key encrypting harness profiles |
| `GITHUB_TOKEN` | optional; Hub-only GitHub credential |
| `DATABASE_URL` | Hub SQLite (Makefile forces absolute `.dev/hub/hub.db`) |
| `TURNOUT_HUB_HTTP_ADDR`, `TURNOUT_HUB_DATA_DIR`, `TURNOUT_WEB_DIST`, `TURNOUT_PREVIEW_DOMAIN`, `TURNOUT_CORS_ORIGINS`, `TURNOUT_GITHUB_POLL_SECS`, `TURNOUT_HUB_IROH_PORT` | Hub config (`crates/hub/src/config.rs`) |
| `TURNOUT_HOME`, `TURNOUT_HUB_ENDPOINT_ID`, `TURNOUT_HUB_ENDPOINT_FILE`, `TURNOUT_JOIN_TOKEN`, `TURNOUT_NODE_NAME`, `TURNOUT_ISOLATION_TIER`, `TURNOUT_CODE_ROOT` | daemon config (`crates/daemon/src/config.rs`) |
| `TURNOUT_HUB_URL` | CLI target |

## 8. Phase 2 workstreams & file ownership

Each workstream only edits files it owns. Shared files (`Cargo.toml` deps, `crates/protocol`,
`state.rs`, `provider/mod.rs` trait, migrations 0001/0002) are frozen except as noted;
need a new dependency? Add it to the crate's own `Cargo.toml` **and** note it in your
summary (root `[workspace.dependencies]` edits are allowed but append-only).

| WS | Scope | Owns |
|---|---|---|
| **W1** | CAS + compute providers + CLI | `crates/cas/**`, `crates/daemon/src/provider/{incus,proxmox,firecracker}.rs` + body of `detect()`, `crates/cli/**` |
| **W2** | Hub core: DB, API, auth, WS, scheduler, crypto | `crates/hub/src/{main,lib,config,error,auth,crypto,ws}.rs`, `crates/hub/src/{api,db,scheduler}/**`, `crates/hub/tests/**`, new `migrations/hub/0003+`; append-only: `crates/protocol/src/{api,events}.rs` |
| **W3** | Hub integrations: iroh transport, bare Git, GitHub, proxy | `crates/hub/src/{transport,git,github}/**`, `crates/hub/src/proxy.rs`; append-only: `crates/protocol/src/rpc.rs` (primary owner) |
| **W4** | Daemon runner + hub client + local cache + IPC | `crates/daemon/src/**` except `provider/{incus,proxmox,firecracker}.rs`, `migrations/daemon/**`; append-only: `rpc.rs` (coordinate with W3) |
| **W5** | Web UI (PWA) + Tauri desktop | `apps/web/**` (except generated `bindings.ts`), `crates/desktop/**` |

Only one agent at a time runs `make bindings`; whoever changes `crates/protocol` regenerates
and commits `bindings.ts` in the same commit.

## 9. Status log (append newest first)

* **Phase 1 (foundation)** — workspace, protocol contracts, migrations, stubs, Makefile, web
  scaffold, desktop scaffold. Working: `make lint test build`, Hub boots (binds iroh, writes
  `hub.key`/`hub.endpoint`, migrates DB, serves `/api/v1/health`), `turnout status`.
  Stubs return `NotImplemented`/`TODO(Wn)` errors. Known: stub `transport::serve` drops the
  iroh endpoint (logs "Endpoint dropped") until W3 implements it.
