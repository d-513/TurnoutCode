# AGENTS.md: Turnout Code

The map of the code for agents. Product behaviour: [`docs/V1_Blueprint.md`](docs/V1_Blueprint.md) wins. Implementation layout: this file wins.
Installing it (Nix, NixOS, container): [`docs/Install.md`](docs/Install.md); every option: [`docs/CONFIG.md`](docs/CONFIG.md). Look and feel: [`DESIGN.md`](DESIGN.md) and [`PRODUCT.md`](PRODUCT.md). What was done when, and what was not tested: [`docs/History.md`](docs/History.md).

## Rules

1. **Keep this file current.** Update it when you add or change a core module, API route, RPC message, DB migration, env var or
   `just` recipe. Keep entries short: say where things are and what must stay true, link to files, don't retell the code.
   Add a line to `docs/History.md` for larger work (what it did, what was not tested).
2. **No backward compatibility.** One user, in development. Rename, remove and reshape APIs, RPC, schema, config and UI freely. No
   fallbacks, version checks, shims, aliases or deprecated fields; delete those you find. Hub, daemons, desktop and web are always built
   and restarted together. If you break `.dev/` state, fix it yourself (`just db`, `just db-reset`).
3. **Fix what you find broken.** A failing, flaky or hanging test, a warning or a broken command is yours, even if you didn't cause it.
   Never skip, `#[ignore]` or filter it out. Only when a fix needs the user (credentials, hardware, a product decision) say so with what you found.
4. **Offline first: the Hub is never a gate.** Without the Hub the app still opens and shows what this computer has (projects, folders,
   files, git, artifacts, cached chats), degraded and honest about it. The desktop app bundles its own UI. No blocking "can't reach the
   Hub" screens. Every feature must say what it does offline (see [Offline](#offline)).
5. **Gate before committing:** `just lint test`. Commit straight to `main`.

## 1. What it is

A self-hosted, multi-user (strict per-user isolation, no cross-user sharing yet) control plane for coding agents that keeps **state** (chats, diffs, uncommitted files, branches, PRs) apart
from **compute** (this PC, servers, Incus, Podman/Docker containers & krun/kata microVMs, Tart). Branch, agent, node and device (desktop or phone) can change
without losing state.

```
 Desktop (Tauri v2) ─┐                                   ┌─ turnoutd (laptop: runner+executor)
 Mobile PWA ─────────┼─ HTTP/JSON + WS ─▶  Hub  ◀─ iroh QUIC (nodes dial out) ─┼─ turnoutd (LAN box, route to Incus/Docker)
 Browser / CLI ──────┘   /api/v1          (axum, SQLite,                        └─ turnoutd (sandbox guest)
                                           bare Git, BLAKE3 vault, scheduler)
```

* **Hub** (`crates/hub`, bin `turnout-hub`): SQLite state, bare Git mirrors (`<data_dir>/repos/<project>.git`), BLAKE3 vault
  (`<data_dir>/vault`), git hosts, scheduler, HTTP/WS API, previews, connected sandbox backends (Incus, Docker/Podman).
* **Node** (`crates/daemon`, bin `turnoutd`): a *runner* (folders, Git/CAS sync, agents over ACP, terminals, ports), an *executor*
  (built-in sandboxes: Podman/Docker containers & krun/kata microVMs, Tart) and/or a *route* the Hub reaches Incus or remote Docker/Podman through. Always dials out to the Hub.
* **Chat** = `Block` in code (UI says chat / session / branch / node, never block or machine). A message may carry a **step**
  (`plan | build | review | reconcile`).
* **Two-layer sync**: commits via Git over iroh (`turnout` remote); uncommitted files via BLAKE3 CAS manifests.
* **Scheduler**: DAG (`block_dependencies`) + `(project, branch)` leases with `lease_epoch` fencing, FIFO `lease_queue`.
* **Agents** (`HarnessKind`): Claude Code, Codex, Antigravity, OpenCode, Kimi Code, GitHub Copilot, Grok Build, Qwen Code.

Out of scope for V1: cross-user collaboration/sharing, extensions, push notifications.

## 2. Stack

Versions are pinned in the root `Cargo.toml` `[workspace.dependencies]`.

| Area | Choice |
|---|---|
| Rust | 2024 edition, rust-version 1.95 |
| Transport | `iroh` 1.x (QUIC), `postcard` framing |
| API | `axum` 0.8 (+ws), `tower-http` 0.6; `specta` 2.0.0-rc.29 + `specta-typescript` 0.0.16 → `apps/web/src/bindings.ts` |
| DB | `sqlx` 0.8 SQLite (WAL, FK on); sqlx-cli 0.8.6 on the host |
| Agents | `agent-client-protocol` 5.x, feature `process` |
| Git / CAS | system `git` via `tokio::process`, `blake3`, `notify` |
| HTTP clients | `reqwest` 0.13 with `rustls-no-provider`: always make clients with `tls::http()` (hub, daemon), or reqwest panics |
| PTY | `portable-pty` 0.9 |
| TUI | `ratatui` 0.29 + `crossterm` 0.28 (`crates/cli`, inside `turnout` binary) |
| Dashboards' JS | `rquickjs` 0.15 without default features (Hub only) |
| Desktop | Tauri **v2** (crates.io latest is a v3 alpha: don't upgrade) |
| Web | React 19, TypeScript 7, Vite 8, Tailwind 4, `@xterm/xterm` 6, vitest, pnpm 11 |

## 3. Layout

```text
justfile, flake.nix          all commands; Linux dev shell for the desktop app and language servers for the Code page
.env.example / .env          dev config (see §8)
nix/, Containerfile         packages + NixOS/home-manager modules (flake.nix), Hub image (§4 Packaging)
packaging/macos/            macOS `.app` + `.dmg` bundler (`bundle.sh`), Homebrew Cask renderer (`render-cask.sh`), Hardened Runtime `entitlements.plist`
brand/                       logo source; `just icons` makes every icon from brand/mark.svg
docs/                        V1_Blueprint (spec), CONFIG (every option), Install, History, plans: Applications, Dashboards, Browser, Computer_Use, Subagents, Environments, Git, Artifacts, Credentials, Modes, Turnout_MCP
migrations/hub/NNNN_*.sql    Hub schema, one numbered file per change (names say what they do)
migrations/daemon/NNNN_*.sql the node's <state_dir>/local_cache.db
crates/
  protocol/   shared contracts (§5.1); examples/export_bindings.rs = `just bindings`
  cas/        BlobStore (<root>/<hex[0..2]>/<hex>), walker (git status -z), snapshot, hydrate, unfinished (merges in progress)
  codegraph/  native Rust Code Graph engine: tree-sitter (11 langs), SCIP wire/JSON decoder, content-addressed per-project SQLite+FTS5 store, resolution, dirty overlay, query engine (§5.22)
  hub/        src/{api,db,scheduler}/ = HTTP handlers / queries / rules; transport/ (iroh), git/ (mirrors), forge/ (git hosts),
              sandboxes/, mcp/ (Streamable HTTP MCP server), oauth.rs (OAuth 2.1), plus one file per topic (branches, code, codegraph, edit, gc, live, ports, browser, proxy, usage, voice, artifacts, credentials, …)
  hub-tests/  the Hub's integration tests: ONE binary, tests/hub/main.rs + <topic>_tests.rs modules; real/mod.rs = real Hub + nodes
  daemon/     src/ (config, hub_client, link, ipc, local_cache, local_view, enroll, child_env, agent_config, usage, …),
              runner/ (everything a chat needs: acp, stream, cas_sync, workspace, tools, ports/, browser/, desktop/, netns/, …), executor/
  cli/        bin `turnout` (CLI + interactive TUI in `src/tui/`, launched via `turnout` on TTY or `turnout tui`)
  desktop/    Tauri v2 app; bundles apps/web/dist
apps/web/src/
  api/        client.ts (the one place deciding where an answer comes from), hub.ts, ws.ts, offline.ts, snapshot.ts
  components/ Layout (shell, sidebar, top bar, place row), PageBranch, Palette, ui.tsx (primitives), form/ (all inputs), status.tsx, Popover, WindowChrome, …
  features/   auth (incl. OAuthAuthorize), projects, graph (timeline), blocks (chat), code, codegraph, terminal (shells on a branch), artifacts, dashboards, apps (a branch's App place + AppScreen), commit, commands, tasks, nodes, settings, usage, voice
  lib/        pure, tested logic: places, sidebar, palette, graph/, timeline, steps, tasks, family, plans, tools, ports, sync, format, pixels, tauri, …
  store/      app.ts, reducer.ts, chats.ts, settled.ts, remembered.ts (where you were per branch), recent.ts (palette)
```

## 4. Build, run, test

Always through `just` (`just` or `just help`).

| Command | What it does |
|---|---|
| `just setup` | first run: `env` + `doctor` + `install` + `db` |
| `just env` | create `.env` from `.env.example` with random secrets (no-op if present) |
| `just doctor` / `doctor-desktop` | check the tools / the desktop's native libs (Linux) |
| `just db` / `db-reset` | create + migrate `.dev/hub/hub.db` (needed by sqlx `query!`) |
| `just bindings` / `check-bindings` | regenerate / verify `apps/web/src/bindings.ts` |
| `just build` / `build-desktop` | default members + web / release desktop app + `turnoutd` |
| `just macos-app` | package macOS `Turnout Code.app` + `.dmg` into `dist/macos/` (`packaging/macos/bundle.sh`) |
| `just app` | Hub + desktop app as a user runs it, no Vite (Linux: inside `nix develop`) |
| `just dev` | Hub on `:7878` + Vite on `:5173` (proxies `/api`, incl. WS) |
| `just watch` | Vite (HMR) + Hub + desktop app, rebuilding and restarting Rust on change via `watchexec` (Linux: inside `nix develop`) |
| `just dev-hub` / `dev-daemon` / `dev-web` / `dev-desktop` | one component (`dev-desktop` shows Vite, so it needs `just dev`) |
| `just cli status` | the `turnout` CLI |
| `just test` | Rust with cargo-nextest (`just test-rust <filter>`) and vitest (`just test-web`), both at once |
| `just lint` | `cargo fmt --check`, clippy `-D warnings`, `tsc`, bindings freshness |
| `just fmt` / `clean` / `clean-dev` | format / remove build output / wipe `.dev/` |
| `just icons` | every icon file from `brand/mark.svg` |
| `just nix-build` / `container` / `container-node` | Nix packages + `nix flake check` / Hub image `localhost/turnout-hub` / Node image `localhost/turnout-node` |

* **Packaging** ([`docs/Install.md`](docs/Install.md)): rolling builds from `main` (GitHub Releases, GHCR containers, and Nix flake). `flake.nix` exports packages
  `turnout-hub` (bundles the web UI, sets `TURNOUT_WEB_DIST`, `git`/`gzip`/`ssh` on PATH), `turnoutd`, `turnout` (all 3 on Linux and macOS), `turnout-desktop` (Linux only),
  `turnout-language-servers` (`nix/packages.nix`; the default set, which `turnoutd` and the app ship as `TURNOUT_LSP_PATH`; `.servers` is the list,
  `.env` makes one from another; the dev shell has the same list), `nixosModules.{hub,node,desktop}` (`nix/node-module.nix` = headless `services.turnoutd` without desktop deps) and `homeManagerModules.desktop` (`nix/*-module.nix`; the daemon's user service and
  its options are shared in `nix/daemon-options.nix`), and `checks.<system>.hub-service` (VM test, needs KVM). **A new `TURNOUT_*` variable
  or daemon/hub setting worth setting at install goes into those option sets too.** Nix and the Containerfile build sqlx's macros against a
  database made from `migrations/hub/*.sql`, so `.sqlx/` is not needed. A changed `apps/web/pnpm-lock.yaml` needs the `pnpmDeps` hash in
  `nix/packages.nix` updated (build once, copy the hash from the error). Flakes only see tracked files: `git add -N` new ones first.
  `Containerfile` = multi-stage Hub (`--target hub`, default) and Node (`--target node`, with socket healthcheck) images (non-root uid 10001, tini, `/var/lib/turnout`); `compose.yaml` runs Hub (+ optional Node with socket passthrough).
  CI (all actions SHA-pinned): `.github/workflows/container.yml` builds and smoke-tests `turnout-hub`, `turnout-node`, and `turnout-sandbox` (`sandboxes/Containerfile`) with podman (amd64 + arm64), and pushes `ghcr.io/<owner>/{turnout-hub,turnout-node,turnout-sandbox}` from `main`; `.github/workflows/nix.yml` evaluates flake packages/modules; `.github/workflows/pages.yml` builds and deploys `site/` (Astro static site supporting `SITE_BASE` / `SITE_URL`) to GitHub Pages.
  **Rolling releases & macOS Homebrew Cask:** `.github/workflows/release.yml` publishes one unified rolling GitHub Release (`rolling-<version>`, keeping last 10) from `main` with macOS Apple Silicon `Turnout Code.app` + `.dmg` (bundling `turnout` CLI+TUI exposed via Cask `binary` stanza, `packaging/macos/bundle.sh`, `otool -L` Apple-only check, optional Developer ID signing + notarization), standalone `turnout-darwin-arm64` binary, Linux `amd64`/`arm64` standalone `turnoutd` + `turnout` CLI+TUI + `turnout-hub` tarballs, `SHA256SUMS.txt`, and updates `Casks/turnout-code.rb` (`packaging/macos/render-cask.sh`) in `HOMEBREW_TAP_REPO` when `HOMEBREW_TAP_TOKEN` is set. `nixosModules.desktop` and `homeManagerModules.desktop` also install `turnout` by default (`cli = true`). `crates/desktop/src/shell_env.rs` hydrates macOS GUI `PATH` from the login shell at startup.
* Smoke test: `just dev-hub`, then `curl localhost:7878/api/v1/health` or `just cli status`.
* Dev state lives in `.dev/` (gitignored): `hub/{hub.db,hub.key,hub.endpoint,hub.addrs,repos/,vault/}`, `daemon/` (`TURNOUT_HOME`), `code/` (`TURNOUT_CODE_ROOT`).
* Tools come from the host (Nix). Missing one: `nix shell nixpkgs#<pkg>`; never install globally. `cargo tauri` is not installed.
* **Desktop on Linux**: build and run inside `nix develop` (`nix develop -c just dev-desktop`). `flake.nix` gives GTK 3, WebKitGTK 4.1,
  libsoup 3, the tray library, GStreamer plugins (microphone) and Nix's *wrapped* `ld.lld` first on PATH (an unwrapped one leaves no
  RUNPATH: `libwayland-client.so.0: cannot open shared object file`). A new native dependency goes in the flake and the `justfile`'s
  `desktop_libs`. macOS needs no shell. No Windows build (the daemon needs Unix sockets).

**Build speed** (cold `cargo build --all-targets` ≈ 58 s, edit + test build 3–7 s; keep it):
* Dev builds: line tables only; dependencies unoptimized and without debug info, except `blake3`; `strip = "none"` (Nix's `strip` breaks macOS dylibs).
* No aws-lc (reqwest uses rustls with iroh's ring provider), no second version of a big crate (`cargo tree -d`), no C builds without need.
* New Hub integration tests are a module in `crates/hub-tests/tests/hub/`, never a new file in `tests/` (each is another binary to link).
  Same for `crates/cas/tests/` (`main.rs` lists the modules). Bins without tests have `test = false` (`turnoutd`, `turnout-hub`).
* **Tests never sleep to wait for something**: wait for the event, poll the state, or gate a scripted agent on a file the test
  writes (`<log>.go`, see `steer_tests.rs`). Long scenarios are several `#[test]`s (each its own Hub), so nextest runs them at once.
  Reap what a test spawns (a zombie counts as alive: stopping it waits out `procs::GRACE`). No network: no real origin URLs.
* vitest runs in `vmThreads` (one jsdom per worker, a fresh context per file; `vite.config.ts`): half the time of forks.
* Linux links with lld (`.cargo/config.toml`); macOS keeps its default linker.
* **Every cargo sees the same C toolchain variables** (`.cargo/config.toml` `[env]`, forced: `CC`, `CXX`, `AR`, `SOURCE_DATE_EPOCH`).
  `nix develop` sets them and a plain shell or an editor doesn't; `ring`, `blake3` and `libsqlite3-sys` rerun their build scripts when
  they change, which rebuilt rustls/reqwest/iroh/axum/sqlx and everything above on every switch. A rebuild you don't expect: find the
  cause with `CARGO_LOG=cargo::core::compiler::fingerprint=info cargo build 2>&1 | grep dirty:`.
* nextest runs every test in its own process and kills one after 3 min (`.config/nextest.toml`).
* `justfile` cargo commands never use `-p` (features unify per selection, so it recompiles half the dependencies); name `--bin`/`--example`, or `--workspace`.
* Scripts in tests must work with BSD tools too (macOS `sed` has no `\|`: use `sed -E`).

## 5. Architecture

### 5.1 Contracts (`crates/protocol`): read before coding

| Module | Contract |
|---|---|
| `ids` | UUIDv7 newtypes `ProjectId, NodeId, BlockId, SessionEventId, HarnessProfileId, OpId, UserId, UserTokenId` (serde = UUID string) |
| `model` | enums stored as snake_case TEXT (`as_str()` / `FromStr`) and the row structs (`Project, Node, Block, SessionEvent + SessionPayload, …`). Every `*_at` is Unix **ms** (`now_ms()`) |
| `api` | `API_PREFIX=/api/v1`, `routes::*` (axum `{param}` syntax), all DTOs (incl. `CommitCi`/`CommitCiCheck`/`CommitCiState`, `GraphCommit.ci`), `ApiError` + `error_codes`. **The route table is the module doc of `api.rs`** |
| `events` | `ServerEvent`: WS JSON tagged by `type` (incl. `CommitCiUpdated`) |
| `rpc` | iroh ALPN `turnout/rpc/1`; each bi-stream starts with a `StreamHeader` (`Control, Git, BlobPut, BlobGet, Pty, Vnc, Tcp, Browser, Forward, Lsp`; `Vnc` = RFB of a chat's or GUI app's screen, relayed by the daemon, §5.19); control = `Hello/Welcome`, `DaemonEvent`, `DaemonRequest`/`HubResponse`, `HubRequest`/`DaemonResponse` (incl. `GetHarnessUsage`/`HarnessUsage`) with `req_id`, `StartBlockSpec`, `rpc_error_codes` (`stale_epoch`, `unfinished`, …). `Json<T>` wraps serde_json-only types inside postcard |
| `framing` | u32 BE length + postcard, max 16 MiB |
| `cas` | `BlobHash` (`"blake3:<64hex>"`), `CasManifest` (`seq`, `base_commit`, `files`, `deleted`, `env_files`, `modes`, `unfinished`) |
| `config` | `RepoConfig` = `.turnout.toml` (`setup_cmd`, `check_cmd`, `include_ignored`, `[env] {flake, packages, nixpkgs, nix}`, `[commit] {style = "conventional", prompt}`, `[capabilities] {browser, desktop}`, `[codegraph] {enabled, scip_enabled, exclude, max_file_bytes}`, `[sandbox]` + `[sandbox.{incus,oci,tart}]`, `[[commands]]` = `AppCommand {name, run, kind, cwd, env, port, node, description, gui, width, height}`, validated by `from_toml_str`) |
| `ports` | per-chat port blocks (pool 20000–32759, `BLOCK_SIZE` 10), `block_env(start)` (injects ONLY `TURNOUT_PORT_RANGE_START` and `TURNOUT_PORT_RANGE_END`), `OpenPort`, `ChatPorts` |
| `bg` | chat-scoped ad-hoc background commands (`BgCommand`, `BgStatus`, `BgOutputResponse`) |
| others | `users`, `oauth`, `usage`, `sync`, `link`, `agent_setup`, `artifacts`, `questions`, `media`, `commands`, `plans`, `tasks`, `agents`, `collab`, `credentials`, `sandboxes`, `browser`, `desktop`, `voice`, `lsp`, `commit_message`, `models`, `apps`, `terminals`: each topic's shared types, described below |

**Changing a contract**: register new UI-facing types in `turnout_protocol::specta_types()`, run `just bindings`, commit `bindings.ts`
in the same commit (only one agent at a time runs it). An `i64` exported to TS needs `#[specta(type = specta_typescript::Number)]`,
`serde_json::Value` needs `#[specta(type = specta_typescript::Unknown)]`.

### 5.2 Hub

* **State** (`state.rs`): `AppState { config, db, events: broadcast::Sender<ScopedEvent>, nodes: NodeRegistry, repos: RepoStore, vault: BlobStore, branches, live, browsers, desktops, ports, bg, apps, terminals, dashboards, oidc, codegraph, commit_ci, usage, mcp, owners }`.
  Every WS broadcast goes through `ScopedEvent` (`emit_to`, `emit_for_project`, `emit_for_block`, `emit_for_node`, `emit_global`, `disconnect_user`) so `/ws` (with 30 s server Ping keepalive, `ws.rs`) delivers only events owned by `auth.user_id` (or global events) and immediately closes sockets on `DisconnectUser`.
  Memory-only registries (`live`, `browsers`, `desktops`, `ports`, `bg`, sync states) accept reports only from the node that `owns_block` and forget a node when it disconnects.
* **Multi-user & Auth** (`migrations/hub/0049_multi_user.sql`, `auth.rs`, `oidc.rs`, `db/users.rs`, `api/users.rs`):
  Users (`admin` | `user`) with Argon2id PHC password hashes (`crypto.rs`), revocable personal API tokens (`tu_…`), per-user sessions (`api_sessions.user_id`), and optional OIDC Authorization Code + PKCE (S256) with `ring`-verified JWKS (`RS256/384/512`, `ES256/384`, `EdDSA`), single-use TTL state + HttpOnly `turnout_oidc_state` cookie CSRF binding, `email_verified: true` guard, allowlists, and admin promotion.
  `auth::require_auth` resolves `AuthUser { user_id, username, role }` (rejecting disabled users immediately) and inserts it into request extensions; every user-owned resource (`projects`, `nodes`, `join_tokens`, `sandbox_backends`, `built_in_backend_settings`, `git_hosts`, per-user SSH keys `<data_dir>/ssh/<user_id>.key`, `harness_profiles`, `harness_profile_bindings`, `credentials`, `voice_settings`) is strictly scoped by `owner_user_id` across HTTP API, WS, previews, proxy routes, scheduler `pick_node`, and daemon RPC/Git streams. Admin-only: `/users*` and `PATCH /settings` (`403`).
* **Seams**: trait `DaemonHandler` (implemented by `scheduler::Scheduler`, called by `transport`); trait `scheduler::Dispatch` (prod
  `RegistryDispatch`, tests `MockDispatch`), reached from handlers via `Extension<Arc<Scheduler>>`; trait `forge::Forge` (git hosts).
  Placement only considers `online` nodes owned by the project's user; `NodeStatus::Draining` = connected, no new placements.
* **Router** (`api::router_with`): public `/health`, `/auth/methods`, `/auth/login` (rate-limited, sets `Secure` behind HTTPS and `Domain` when Host sits on/under `preview_domain`), `/auth/oidc/start`, `/auth/oidc/callback`, `/guest/turnoutd`, `/artifacts/view/…`, root `/.well-known/oauth-protected-resource[/*]`, `/.well-known/oauth-authorization-server`, `/api/v1/oauth/{register,authorize,token,revoke}`, and `/mcp` (Streamable HTTP MCP server with 42 user-scoped tools + OAuth 2.1 PKCE S256 / RFC 8707 / RFC 7591 / refresh rotation, `migrations/hub/0056_mcp_oauth.sql`, `oauth.rs`, `db/oauth.rs`, `mcp/{mod,tools}.rs`, mounted explicitly before `proxy::preview_routes()`); everything else (incl. `/auth/logout`, `/auth/me`, `/auth/password`, `/auth/tokens`, `/oauth/{authorize/info,authorize/decision,grants}`, `/usage` [60 s per-user cache, `usage.rs`, `api/usage.rs`, `daemon/src/usage.rs`], `/users`, `/ws`, and the PTY/VNC/TCP/browser/LSP sockets of `proxy::api_routes()`) behind `auth::require_auth` (Bearer → `?token=` → `turnout_session` cookie). **`proxy::preview_routes()` owns the root fallback** (authenticated per-user previews — strips `turnout_session` before forwarding upstream and preserves `X-Forwarded-Proto` — else the SPA from `web_dist`, unknown `/api/v1/*` → 404).
  Never add a second fallback in `api/mod.rs`. The Hub always allows the desktop app's origins (`api/mod.rs::DESKTOP_ORIGINS`).
* `config.rs` = `HubConfig` (strict defaults < `hub.toml` < UI `hub_settings` < `TURNOUT_*` env < flags, §8; refuses placeholder `TURNOUT_SECRET_KEY` unless `TURNOUT_ALLOW_INSECURE_KEY=1`; skips `.env` when `TURNOUT_NO_DOTENV=1`; `allow_ui_config_edit = false` locks `PATCH /settings`); `settings.rs` = effective global config (`GET|PATCH /settings` → `HubSettings`, all global UI settings incl. `sandbox_default_*` also supported in `hub.toml` & env).
* Shuts down gracefully on SIGINT/SIGTERM (HTTP drains ≤ 5 s, then iroh and the DB pool close). Runs as a system service on FHS `/var/lib/turnout`.
* `POST /projects` takes a local path (`/abs/path`, `file://…`) as `origin_url` (must be a repo root; its HEAD is the default branch) and optional `default_use_browser` (`true`) / `default_desktop_mode` (`off` | `isolated` | `host`, default `off`; migrations `0051_project_capabilities.sql`, `0054_desktop_cua_mode.sql`).
  `PATCH /projects/{id}` renames, changes origin, and updates default capabilities. Delete is refused while a chat runs; it doesn't delete folders on nodes.
* Bare mirrors are never unborn (`RepoStore::ensure_initial_commit`).

### 5.3 Nodes

* **Command line** (`daemon/src/cli.rs`, `main.rs`): `turnoutd join <hub-url> [--join-token T | --api-token T] [--node-name N] [--run-chats off]
  [--host-sandboxes off] [--no-service]`, `status` (exit 0 = running and connected), `leave [--forget]`, `run` (foreground; no verb = `run`, so
  `turnoutd --host-sandboxes off` still works for guests). `main` loads `.env` before parsing; `run` reads `node.toml` (§8). A new verb or flag goes in `cli.rs` with its parse test.
* **Adding a computer** (`daemon/src/join.rs`, `service.rs`; test `hub-tests/.../join_tests.rs`): `join` = `GET /health` → hold `daemon.lock`
  → connect once with the token (`run_session` with a handler that serves nothing) until `Welcome` (the node id lands in `local_cache.db`)
  → write `hub_url` (+ `node_name`, `run_chats`, `host_sandboxes` when given) into `node.toml` → register the service. **A token is
  never stored**; nothing is written when the Hub can't be reached or refuses. A running `turnoutd` on that state refuses a new token
  (no second link with one key). **The service** (`service.rs`): `~/.config/systemd/user/turnoutd.service` (`systemctl --user daemon-reload,
  enable, restart`) or `~/Library/LaunchAgents/dev.turnout.node.plist` (`launchctl bootstrap gui/<uid>`); runs `<stable_path(exe)> run` with the
  joining shell's `PATH` (agent CLIs) and, for `TURNOUT_HOME` setups, its folders. Only a plain file carrying the `Written by turnoutd join`
  mark is ours: a symlink or a `turnoutd.service` in `/etc/systemd/user` etc. (NixOS/home-manager module) is `Registration::Elsewhere`, never
  written or removed, `join` just saves settings. `Ctl` is the seam for `systemctl`/`launchctl` (tests use a recorder: **never run the real
  one in a test**). `leave` removes ours; `--forget` also clears what `join` saved and deletes `node.key` + `local_cache.db`. This service is
  the desktop app's `external` daemon (§5.4). `stable_path` (Nix profile link instead of a store path) is shared with the app's login item.
* **Joining** (`daemon/src/hub_client.rs`, `enroll.rs`; Hub `scheduler/daemon.rs::hello_inner`): `Hello` with a one-time join token
  (new node) or a known `node_id` whose stored endpoint matches the peer. A token is sent only when never joined or rejected:
  `TURNOUT_JOIN_TOKEN`, else auto-enroll via `POST /nodes/join-tokens` with `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN` (never stored).
  Hub endpoint: `TURNOUT_HUB_ENDPOINT_ID` → `TURNOUT_HUB_ENDPOINT_FILE` → `GET /health`.
* **iroh paths** (`hub/src/transport/mod.rs`, `daemon/src/link.rs`, `protocol/src/link.rs`): n0 preset. Nodes dial the Hub's id
  **with direct addresses**: `hub.addrs` next to the endpoint file, plus `HealthResponse.addrs` (live, re-read on reconnect). So a LAN
  is direct from the first packet and works without internet; with the id only it starts through a relay. `transport_config()` raises
  bi-streams to `MAX_STREAMS` (1024) on both ends (every PTY, preview connection, forward, Git and blob transfer is one). `GET /nodes/links`
  → `NodeLink {path: direct|relay, rtt_ms}`. `TURNOUT_HUB_IROH_PORT` fixes the UDP port (v4 + v6).
* **Roles**: `run_chats` / `host_sandboxes` (`--run-chats off`, `TURNOUT_RUN_CHATS=0`, `node.toml`; env/CLI strictly wins; sandboxes are
  runner-only). Neither = route only. `pick_node` ignores a pin to a node without a runner.
* **Paths** (`config.rs`, XDG everywhere): `config_dir()` (`node.toml`, `desktop.json`), `state_dir()` (`node.key`, `local_cache.db`, `blobs/`,
  `profiles/`, `browser/`, `daemon.lock`), `runtime_dir()` (`daemon.sock`). `TURNOUT_HOME` puts all three in one folder (dev, sandboxes),
  `TURNOUT_RUNTIME_DIR` moves the socket. Use these methods, never `cfg.home`. `daemon.lock` = one daemon per state dir; its holder
  writes `attach::LockInfo {pid, socket, build}` into it (a second daemon exits naming it), so a daemon on another socket is still found.
* **Node config** (`config.rs::SettingsStore`, `<config_dir>/node.toml`, `NodeConfigView` / `UpdateNodeConfigRequest`): one TOML config file per node, editable locally via IPC (`get_settings` / `update_settings`) and remotely via Hub API (`GET`/`PATCH /nodes/{id}/config` → `HubRequest::{GetNodeConfig, UpdateNodeConfig}`), both structured fields and raw `node.toml`. Strict `ENV > node.toml > default`; `allow_ui_config_edit = false` (or read-only `node.toml`) disables UI edits. Folders, `browser_path`, `isolate_network` apply live; the rest set `restart_required`. `NodeConfigView.browser` = the browser found now.
* **IPC** (`ipc.rs`, `daemon.sock`): `ping` → `{pid, version, state_dir, socket}` (`version` = `turnout_daemon::BUILD`, version +
  commit from `daemon/build.rs`; Nix builds pass `TURNOUT_COMMIT`), `get_settings`, `update_settings {patch}` (empty string / `0` clears), `inspect_local_dir`, `get_project_folders`, `set_project_folder {project_id, path, seed_hub}`, `status`,
  `local {query}` (read-only view of this computer for offline: `local_view.rs::LocalQuery` = `overview`, `events`, `tree|file|diff`,
  `commits`, `artifacts`, `artifact_file`).
* **Child processes** (`child_env.rs`): agents, terminals, setup and checks never inherit `TURNOUT_*` or Turnout's own `.env` entries
  (`RUST_LOG`). A new kind of child process must do the same.
* **Workspaces** (`runner/workspace.rs`): a project's main folder is its remembered per-node override (`project_folders` in `local_cache.db`,
  set via `set_project_folder` or desktop local import), falling back lazily to `<code_root>/<repo>` when unset on that node. On hosts,
  `project.default_branch` (`main`/`master`) always runs in the main folder, and other branches get sibling worktrees
  `<main>-turnout/<slug>` (or `<worktree_root>/<name>/<slug>`). If `<repo>` in `code_root` is another project's or the user's folder, the
  folders are named `<repo>-<end of id>` (`dir_name`); what's in the way is moved aside, never deleted. Before a folder is moved or
  deleted, its origin fetches stop (`stop_fetches`).
* **Nix environment** (`runner/nixenv.rs`, `[env]` in `.turnout.toml`): never installs or changes anything on the computer; if the repo
  declares an environment, every chat in that folder runs in it. Choice: `env.nix = false` (none) > `env.flake` > `env.packages` (a
  nixpkgs shell, `env.nixpkgs` or the registry's) > `.envrc` `use flake [ref]` > `flake.nix`. `nix print-dev-env --json` (flags for
  this run only: nix-command + flakes; no `--accept-flake-config`, `--no-write-lock-file`, `--profile` as GC root, stdin closed) is made
  by `Runner::run_prep` in the background before the first prompt (same task as setup, note `env` with Nix's last lines as progress).
  Its exported variables, without the shell's own (`HOME`, `SHELL`, `TMPDIR`, derivation attributes, `dropped`), the process's `PATH`
  appended, go into `Runner::chat_env` (agent, terminals, setup, `procs::command`) and the check (`check.rs`), keyed by folder.
  Cache: memory + `<state_dir>/nixenv/<key>.json`, `key` = hash of `[env]`, the choice, `flake.nix`/`flake.lock`/`*.nix`/`nix/`; a
  kept one whose store paths were collected is made again. No Nix, an error or a timeout = a failed `env` note and the plain
  environment. A running agent keeps its environment until its process restarts. Sandboxes run the same code (nix must be there).
* **Repo setup** (`runner/mod.rs::run_prep`): `setup_cmd` (inside the Nix environment) runs once per workspace before the first prompt, again after a failure or a
  changed command; the agent starts even if it fails. Setup output, a broken `.turnout.toml` and crashes are Turnout **notes**
  (`ToolCall` with `raw.turnout`, `SessionEmitter::note`), never `AgentMsg` (the Hub reads `AgentMsg` as "prompt answered").
* **Executor seam** (`executor/mod.rs`): trait `Executor` (one per built-in sandbox type: `oci.rs`, `tart.rs`), `ProvisionSpec`, `detect()`.
* **Desktop seam** (`daemon/src/attach.rs`): `look(cfg) -> Seen` (who answers on the socket, who holds `daemon.lock`), the pure rule
  `decide(NodeMode, &Seen, waited) -> Plan::{Attach, Wait, Stuck, RunInApp, Absent, Off}` (tested there), `start_in_process(cfg) ->
  DaemonHandle`. Never a second daemon while one holds the state dir; one holding it without answering is waited for 30 s, then "stuck".

### 5.4 Desktop app (`crates/desktop`)

* Shows the web UI **bundled into the app** (`frontendDist` = `apps/web/dist`, origin `tauri://localhost`), never the Hub's; opens with
  or without a Hub. The UI calls the Hub at `hub_address` cross-origin (Bearer from localStorage, WebSockets with `?token=`).
  Doesn't compile without `apps/web/dist` (`just build-web`). Loads `.env` like the others; debug builds print the page's console.
* **Which node** (`daemon.rs::DaemonState::tick`, every 5 s, 1 s while something changes): `attach::look` + `decide` with the app's `node`
  setting: `auto` (a running `turnoutd`, else the node in-process; takes over when that one stops), `external` (only a `turnoutd` that runs on its own: the service
  `turnoutd join` registers, a module's, one by hand; waited for, used again after a restart), `off` (viewer only; one that runs anyway is used). A failing in-app node is retried
  with backoff (10 s doubling to 5 min). `daemon_status` → `DaemonStatusView {mode, pid, socket, state_dir, build, problem, warnings,
  hub_online, node_id}`; the tray's status line says the same, Settings → This computer shows it. Every IPC call goes to the node in use
  (`DaemonState::socket`), else falls back to the files.
* **App settings** (`prefs.rs`, `<config_dir>/desktop.json`, `get_app_settings` / `update_app_settings`): `node` (file key `desktop_node`, default
  `TURNOUT_DESKTOP_NODE`, else `auto`; next start), `close_to_tray` (default on; live; off = closing the window quits), `start_hidden`
  (default off; started with `--autostart` it stays in the tray), `autostart` (live; the login item itself, `autostart.rs`: XDG
  `autostart/dev.turnout.code.desktop` or `~/Library/LaunchAgents/dev.turnout.code.plist`, run with `--autostart`; one the app didn't write
  counts as on and is left alone; its own is rewritten at start to the current path, a Nix profile path rather than the store).
  `--hidden` always starts in the tray.
* **Lifecycle**: one app per runtime dir (`single.rs`: `desktop.lock` + `desktop.sock`; a second start shows the first's window and
  exits, quietly with `--autostart`). Quit (tray, Cmd+Q, SIGTERM/SIGINT/SIGHUP e.g. at logout) stops the in-process node (≤ 8 s); an
  external one keeps running. The app installs no service: a `turnoutd` that outlives it is `turnoutd join`'s (§5.3) or the packaging's (`nix/`), mode `external`.
* Tauri commands (`main.rs`): `get_local_settings`, `update_local_settings`, `get_app_settings`, `update_app_settings`, `inspect_local_dir`, `pick_folder`, `daemon_status`,
  `hub_address`, `local_view` (IPC `local`, else read `local_cache.db` directly), `window_buttons`. **A new command** goes in `build.rs`,
  `generate_handler!`, `capabilities/default.json` and `UI_PERMISSIONS` (used for `TURNOUT_DESKTOP_URL`; a test keeps both equal).
* Window (`main.rs` builds it, `"create": false`): `links.rs` opens `target="_blank"` links in the user's browser. Frameless; macOS
  floats its own buttons. On Linux `titlebar.rs` has GTK draw the buttons with the user's theme (order and side from
  `gtk-decoration-layout`) in an offscreen window at the app's scale; `WindowChrome.tsx` places them in whole screen pixels and draws
  its own glyphs if the theme draws nothing; they sit at `z-[60]` (keep other layers but menus and toasts below). On Wayland GTK only
  reads GNOME's settings, so KDE's `gtk-3.0/settings.ini` is applied and watched. Test window looks on Wayland, not only Xvfb.
* Scale (`scale.rs`): KDE Wayland with a fractional Xwayland scale → GTK on X11 and the page zoomed by scale ÷ GTK scale. WebKitGTK
  already zooms by `gtk-xft-dpi`/96, so `set_zoom` gets only the rest.
* Microphone: `PermissionKind::Microphone` + WebKitGTK MediaStream (`set_up_webkit`, which keeps WebKit smooth scrolling enabled: `set_enable_smooth_scrolling(true)`); macOS `Info.plist`.

### 5.5 Sync: folders ↔ Hub

"Sync" is node folder ↔ Hub (Git + CAS), never origin.

* **Commits**: Git over iroh. Hub runs `git <svc> --stateless-rpc [--advertise-refs]`; the daemon's `runner/git_proxy.rs` is a loopback
  smart-HTTP remote (`turnout`). Branches made in a folder are pushed to `refs/turnout/incoming/<node>/<branch>`; `branches::received`
  creates or fast-forwards, never overwrites, never touches one another node holds; the Hub runs it after every push, also when the
  node is gone before the answer (`git_stream.rs`). Rewritten branches go with `--force-with-lease`.
  Commits sync without a file change (the watcher watches the git dir's `logs/`).
* **Uncommitted files**: `runner/cas_sync.rs` snapshots to a `CasManifest`, blobs to the vault. `restore` runs once per arrival of a
  branch on a node (also for an empty snapshot, which resets to the Hub's tip); what the folder had goes to `refs/turnout/carried/`.
  Folders of held branches are watched from daemon start (`Runner::follow_files`). The watcher ignores `Access` events.
* **Unfinished Git operations** (`cas/src/unfinished.rs`): merge, cherry-pick and revert travel with the manifest (index, conflict stages
  and parents as a commit at `refs/turnout/unfinished/<sha>`; kept/pruned by `branches.rs::{keep_unfinished, drop_finished}`). Rebase,
  am and bisect stay in their folder and anything that would move or commit the branch is refused (`UNFINISHED`). A manifest with
  `unfinished` or `modes` is never empty.
* **Blobs**: anything that refers to one must be in `CasManifest::blob_hashes()` (or kept explicitly, like artifacts and media), else
  `gc.rs` deletes it after 1 h. `BlobStore::contains` refreshes a blob's age.
* **Visibility** (`protocol/src/sync.rs`, daemon `runner/sync_state.rs`, Hub `scheduler/sync.rs`, web `lib/sync.ts` + `SyncNote.tsx`):
  per held branch folder a `BranchSync` (changed files, unpushed commits, progress, `recorded_offline`, `synced_at`) as
  `DaemonEvent::Sync` (never queued, ≤ 5/s, all resent on connect). Hub keeps the latest in memory from the lease holder only;
  `GET /projects/{id}/branch-sync`, `ServerEvent::SyncChanged`. **Sync now** = `POST …/code/refresh`.
* **Sync mode** (`hub_settings.sync_mode`: `automatic` | `manual`, sent in `Welcome` and `HubRequest::SetSyncMode`): manual stops only the
  debounce loop of `CasSync::watch`, the ref watcher in `publish.rs` and the post-turn sync. Everything Turnout itself needs still syncs
  (refresh, release, move, delete, commit, reset, edit, follow, checks, switch/open/rename, stop). Artifacts stay automatic.
* **Offline**: a sync that can't reach the Hub records locally and `reconcile_offline` brings it later. On every (re)connect each held
  folder syncs again (`Runner::follow_files`), also when the process kept running: that pushes commits made meanwhile and retries a
  sync that broke off. A `ReconcileOffline` asked twice is answered the same (`handed_over`: one quarantine branch, one merge chat).
* **Outbox** (`hub_client.rs`): queued events are acked only once the Hub has answered a request sent after them on the control stream
  (`confirm_read`); written is not received. What a broken link swallowed is replayed, so queued events must be idempotent at the Hub.
* **Editing by hand** (`scheduler/edit.rs`, Hub `edit.rs`, daemon `runner/edit.rs`): `POST …/code/edit` opens the branch's one session
  (`edit_sessions`, counts in `active_count`; ends after `EDIT_SESSION_TTL_SECS`), `POST …/code/edit/{session}` saves all or nothing
  (`stale` if the base moved), `DELETE` ends it. The holding node writes (`HubRequest::EditBranch`); without one the Hub makes the
  snapshot itself after raising `lease_epoch`. Lock order: `merge_lock` → `writing` (per branch) → `lock`. Whatever gives a branch away
  must ask `db::edits::on`.

### 5.6 Chats

**Lifecycle** (daemon `runner/acp.rs`, Hub `scheduler/`): each turn → `running`; turn end with nothing queued → `completed` (hold
released, lease stays on the node). A new prompt reuses the chat's live ACP session. The daemon never emits `UserPrompt` (the Hub
records prompts). A failed agent leaves its reason as an `agent_msg`; chats working when the daemon died are `failed` at its next start
with a note (`local_cache::take_interrupted`). Stopped by the user = `stopped`, not `failed`. Retry resends the last prompt
(`Scheduler::replay`). Several chats on one branch run at once in one folder, each with its own agent process and port block.

**Conversation** (`scheduler/conversation.rs`):
* Messages go to the agent only with `StartBlock`. One written while the agent works waits at the Hub (`blocks.delivered_seq`), so it can
  still be changed, deleted or sent to another agent.
* Every event knows its message (`SessionEvent.turn`). Order = turn by turn, then `seq` (`model::in_order`, `db::events::conversation`,
  web `timeline.ts::inOrder`). **Never read a conversation by `seq` alone**: that is arrival order, for paging.
* `Block.work {turn, harness, since}` = what the agent is on (null = idle). `PATCH harness` applies to the next message (`Handoff` recorded).
* `POST /blocks/{id}/rewind` removes a message and everything after (optionally new text; `restore_files` puts the branch back to the
  message's `message_states` row). Message pins: `PUT|DELETE /blocks/{id}/pins/{event}`. Chat pinning (`0052_block_pinned.sql`): `Block.pinned_at`, toggled via `PATCH /blocks/{id} {pinned}` (without bumping `updated_at`); pinned chats appear in the sidebar's Pinned section, float to the top of their branch, and get a boost in the palette.
* **Catch-up** (`scheduler/transcript.rs`, pure): no agent is handed a context. Before a message the node sends `DaemonRequest::CatchUp
  {known, next}` and gets `{kept, missed, reset}`; the node remembers per chat and agent what each session was given (`runner/memory.rs`)
  and resumes, forks at a cursor or starts fresh with the transcript.
* **Send now** (`scheduler/steer.rs`, `Scheduler::try_steer`): `POST /blocks/{id}/messages/{event}/steer` sends the waiting messages up to
  that one as `_session/steering` (only agents whose `initialize` says `_meta.steering.supported`, reported as `Work.can_steer`). On
  `Ack` the message is delivered and becomes `Work.turn`; anything else leaves it waiting with a reason.

**Steps** (`StepKind`, Hub `scheduler/steps.rs`, daemon `runner/steps.rs`, web `lib/steps.ts`):
* **The text is only the user's words; a step is data.** `step` + `step_input {plan, base, problems}` on prompt/create/rewind requests.
  `steps.rs` is the one place with briefs: `prepare_step` completes the input (Review's base = parent branch else default; problems only
  for Build), `record_prompt` records `UserPrompt` then `StepBrief {input, brief}`; agents get brief + text. Fix = Build with a review's problems.
* Plan and Review run in the agent's plan mode; Claude's `ExitPlanMode` in Plan is saved to `plans/<slug>.md`. Build answers `ask` and
  questions itself. `verdict(ok, problems[])` records `Verdict` (Review only). The live-session path of `Runner::start_block` must
  refresh `BlockState.step`. Reviewers can't edit: plan mode, edit permissions refused (`acp.rs::refusal`), folder put back at turn
  end (`runner/readonly.rs`), no check.

**Slash commands** (`protocol/src/commands.rs`, Hub `db|scheduler|api/commands.rs`, web `lib/commands.ts` + `features/commands/`):
* Agents' own: `available_commands_update` → `DaemonEvent::Commands {harness}` → stored per (node, harness) → `GET /agent-commands`
  (node given, else the chat's node, else the latest anywhere). An agent runs a command only when it is the **only** text of its prompt,
  so such a turn sends just that; other messages and catch-up wait for the next turn.
* Turnout's own (`TURNOUT_COMMANDS`, run in the browser): `/clear`, `/plan` `/build` `/review`, `/stop`, `/agent`, `/effort`. Turnout's
  names win over the agent's. `/clear` = `POST /blocks/{id}/clear` (idle chats only): a `Cleared` marker; catch-up ignores what's before
  it and `reset: true` makes the node start a new session.

**Live text** (`runner/stream.rs`, pure): ACP updates → `LiveChunk`s (memory only: `DaemonEvent::Live` → `hub/src/live.rs` →
`ServerEvent::Live`; each chunk names the length before it) and, once finished, session events. `BlockDetail.live` for late openers.
A tool call with an empty title is still being written. A WS client that falls behind is dropped and reloads.

**Other things a chat carries**:
* Commands in the background (Claude, `stream.rs::backgrounded`): a call that returned while its command runs on gets status `background`; the
  daemon follows Claude's output file (`acp.rs::read_background`, 1 s) as `LivePart::Background`, which Hub (`live.rs`) and web (`lib/live.ts`,
  `withLive`) keep after the turn like a check; the adapter's later `terminal_exit` (or the session's end) makes it `completed`. Claude's turns
  without a prompt (after such a command) are flushed at their `usage_update` with a cost.
* Approvals: `ApprovalReq.options` are the agent's own `ApprovalOption {id, name, kind}`; CLI approve/reject pick the fitting kind (`ops.rs::resolve`).
* Effort (`Block.effort`): always explicit (`Effort`, defaults to `Effort::DEFAULT` = `high`), set through the ACP config option of category `thought_level` (nearest step, with a note).
  `AgentConfig` (access, step, effort) is applied before each turn; `ConfigureBlock` changes effort mid-turn.
* Questions (`questions.rs` in protocol, Hub scheduler, daemon runner): `elicitation/create` → `Question`; answer
  `BlockAction::Answer` → `HubRequest::AnswerQuestion` (a second answer is 409). Open question = `needs_approval`; a new message
  declines it; stop, move and turn end close it. Agents without their own way get the `ask` tool.
* Media (`protocol/src/media.rs`, `runner/media.rs`, `api/media.rs`): images/audio/resources from agents and the `show(path)` tool
  → `Media {hash, mime, source}`; base64 never stays in `raw`. `GET /blocks/{id}/media/{hash}` serves only that chat's media. Made
  offline: kept in the local store and uploaded later (`media::keep_or_later`, `send_unsent`). That holds for every path (agent blocks, tool results incl. subagents', `show`).
* Task lists (`protocol/src/plans.rs`, `stream.rs::Track::plan`, `scheduler/plans.rs`, web `lib/plans.ts`): `plan_update` →
  `Plan {plan_id, session_id, entries}` (whole list, only when changed; empty = removed). `Block.plan` = summary of the chat's own list.
* Native subagents (Claude's Task, Codex threads): `subagent_update` → `Subagent`, `SubagentMsg`, `SubagentTool` events, never
  `AgentMsg`/`ToolCall`. Stop = `StopSubagent` → `session/cancel` on the child. Children are never prompted.
* Check (`runner/check.rs`): after a turn the user didn't stop, `check_cmd` runs once nobody works in the folder (own process group,
  10 min, last 64 KiB); skipped when the last run passed and nothing changed. `Check` events → `BranchLane.check`.
* Commit (`scheduler/commit.rs`): `POST …/code/commit` → committed, or queued in `pending_commits` while an agent works.
  `…/commit/suggest` asks the holder for a one-shot message (`runner/oneshot.rs`; keep one-shot code out of `acp.rs`), may name `groups` to split. Style: the latest commits', unless `.turnout.toml` `[commit]` sets
  `style` and/or `prompt` (read from the branch's folder in `suggest_commit`; the fallback without an agent follows `style` only).
  **Agent, model and effort for small jobs** (commit messages and chat titles; `protocol/src/models.rs`, `HubSettings.helper_agent {harness, model, effort}`, `settings::helper_agent`; Settings → Hub "Agent for small jobs"): `harness: null` =
  automatic (the branch's latest chat's agent, else the node's first, and the quickest model); a chosen agent the node doesn't have falls back to
  automatic, and a model only goes with the agent it was chosen for (`HubRequest::SuggestCommitMessage.model`). The daemon's one-shot sets it
  through the config option of category `model` / `session/set_model` (`oneshot.rs::chosen_model`: the agent's own spelling, else sent as typed).
  `effort` goes with any agent, automatic included (`SuggestCommitMessage.effort`; `oneshot.rs::effort_choice`: the nearest step, like chats'
  `acp.rs::nearest_effort`; `null` = the agent's least).
  **Every new one-shot helper job uses the same choice.** Models are listed per (node, agent) from `session/new` of chats
  (`DaemonEvent::Models` → `db/models.rs`, table `agent_models` → `GET /agent-models?harness&node_id`); empty until a chat of that agent has
  started, so Settings also takes any typed name.

**Chat titles** (`scheduler/titles.rs`, migration 0043 `blocks.title_source` = `TitleSource`: `prompt | helper | agent | user | turnout`, not in `Block`):
best source wins, each writer replaces only the sources below it in one SQL statement (`db::blocks::set_title_if`): user (`PATCH /blocks/{id}`
`title`, never replaced by anything automatic) > agent (`session_info_update` → `DaemonEvent::ChatTitle` → `agent_titled`, only from the node that owns the chat)
> helper (after the chat's **first** user message with text, `record_prompt` → `name_after` → `name_now`: `HubRequest::SuggestChatTitle` to the node
holding the branch, waits ≤ 60 s for one, same `helper_agent` choice, `oneshot::suggest_title` / `parse_title`, one try, a failure keeps the
placeholder) > prompt (the browser's cut-down message, `ChatComposer.tsx::chatTitle`). Chats named by Turnout or the spawning agent
(`NewBlock.title_source = Turnout`: subagents, task rounds, reviewers, merges, PR chats) are never retitled. **A new way to create a chat from a user's
prompt sets `Prompt`; anything else sets `Turnout`.** Web rename: `features/blocks/RenameChat.tsx` (`requestRename`, one `RenameHost` in `App.tsx`;
chat menu, double click on the title in the top bar, timeline chat menu `R`); needs the Hub.

**Tasks** (`protocol/src/tasks.rs`, `scheduler/tasks.rs`): `CreateBlockRequest.task {goal, review, limit}` = Build on a new branch kept at
work round by round: red check → another round; green → commit "Round N: goal", then a hidden reviewer (`Block.reviewer`, another agent if
any, `reviewer_for`) if `review`. Limit or the same failure twice → `NeedsYou`. `resume_tasks` at Hub start. The composer's
Step picker offers "Task" (limit, reviewer); there is no way to run one task several times over: use steps.

### 5.7 Branches

* **Graph** (`hub/src/branches.rs`, `git/refs.rs`): a lane for every Hub branch and every `refs/remotes/origin/*` (made locally on demand,
  `ensure_local`); parents in `project_branches`. `POST …/graph/commits` → `LaneCommits[]`. `refresh` fetches on open, sync and poll; it runs in its own task, to the end, whoever stops waiting.
  **Call `changed` whenever branches or uncommitted work change** (emits `BranchesChanged`, coalesced 1 s).
* **Merging** (`scheduler/merge.rs`): `…/branches/merge/preview` (fewest conflicts first), `…/branches/merge {heads, base, reconcile,
  archive}` merges one by one in the Hub's mirror (idle uncommitted work committed first; running chats and offline nodes block) and stops
  at the first conflict, which becomes a **Reconcile** step in a chat on the receiving branch (`reconciles` table). It is finished when the
  other side is in and no markers are left (`settle()` at turn end, Approve, tick, commit). Nothing merges through a branch mid-step or
  while its task works (`merge_blocker`). `…/branches/pull` brings origin in with the same code (`merge_or_resolve`).
* **Merged is not over**: a merge only adds a curve. The branch keeps its line, actions and chats (`BranchLane.merges`; `merged_into` = the
  last one while the tip hasn't moved).
* **Archive** (`scheduler/archive.rs`): `PUT …/branches/archive {branches, archived}` hides a branch, keeps everything. Refused
  (`archivable`) for the default branch or one with work, a lease, lock, reconcile, edit session or uncommitted files. Any activity there
  un-archives it (`Scheduler::usable` → `wake_branch`).
  **One rule: archived = hidden from every default view, shown only where the user asks.** The Hub's graph still carries archived lanes
  (`BranchLane.archived_at`, the default branch never has it); the web hides them through `lib/graph/branches.ts`: `isArchived`, `unarchived(lanes)` (project
  landing, branch counts) and `pickable(names, lanes, keep)` (every picker: `branchOptions`, Code, Application, Bring together, move, step line). `keep` = the
  branch the page is on or what is chosen, so a deep link to an archived branch still opens and its picker never shows blank. Explicit places: branch panel's Archived
  filter, the sidebar's collapsed Archived group (chats), the timeline's `pinned`, clean-up (to delete them), the agents' `status` (listed last). A new list or picker
  of branches goes through those helpers.
* **Keep up to date** (`PUT …/branches/follow`): `follow_bases` every 10 s brings a moved base into an idle branch; conflicts → Needs you.
* **Merges seen in Git** (`hub/src/observe.rs`): compares tips with `seen_heads` and records merges made anywhere (folders, origin) in
  `branch_merges`. Runs in `changed`, `received` and `graph`.
* **Deleting** (`scheduler/cleanup.rs`): `GET …/branches/usage`, `POST …/branches/delete {folders | branch}`; nodes save, rename to
  `.deleted-*`, delete; offline nodes via `folder_removals`. A `deleted_branches` row refuses pushes, snapshots and prompts. **Code that
  starts work on a branch calls `Scheduler::usable`**; whatever occupies a branch must be in `Scheduler::in_the_way`.
* **Undo points** (`history.rs`, `scheduler/undo.rs`): every non-forward move keeps the old tip at `refs/turnout/undo/<branch>/<ms>` (30
  days). **Anything new that moves a branch backwards calls `history::keep`.** `GET|POST …/branches/undo`.
* **Origin rewritten**: `refs/turnout/seen/<branch>` = what both had last; `BranchLane.origin_rewritten`, `…/branches/rewritten
  {replay|take_theirs|keep_mine}` (`RepoStore::replay`). Push uses force-with-lease against `seen`, never `--force`. Nothing reaches
  origin without `push`.
* **Working with others** (`collab.rs` in hub/git/scheduler/db, daemon `runner/{follow,rename}.rs`): before `StartBlock` the Hub fetches
  (≤ every 30 s) and fast-forwards a clean branch. `BranchLane.incoming`; Bring in rebases when the own commits are on no origin ref, else
  merges (choice in `project_bring_in`). Restack = `rebase --onto`. `git branch -m` in a folder renames every row in `db/collab.rs::NAMED`.
* **Moving a chat** (`scheduler/moves.rs`, `BlockAction::Move`): to another branch and/or node, also mid-turn; `StopBlock` ends the agent
  quietly; a branch leaving its node is released (`FlushAndRelease`); an unreachable node is fenced (`lease_epoch` + 1). **A branch is on
  one node at a time.** Sandbox → computer drops Full access to Auto.

### 5.8 Turnout's tools for agents, and chats started by chats

* **Tool server** (`runner/tools.rs`): MCP on 127.0.0.1, a token per chat, added to every session whose agent supports HTTP MCP and
  `session/resume`. Branch tools `status`, `open_branch`, `close_branch`, `switch_branch`, `move_to_node` → `scheduler/moves.rs` (the
  rules live there); `archive_branch`/`unarchive_branch` via `AgentTool`. No merge tools: agents open a branch and use plain git.
  Also `browser_*` (§5.12) and `desktop_*` (§5.19), both listed lazily and only when the node can run them.
* `switch_branch` (`runner/switch.rs`) moves a working chat into the other branch's folder; its process resumes there next turn. If an
  agent uses plain `git switch`, `Runner::settle` moves the chat at turn end and puts the folder back (another chat still there → folder
  goes back at once). Uncommitted work passes through `refs/turnout/carried/`.
* `open_branch` (`runner/open.rs`, `branch_locks`): the chat gets another branch's folder while staying on its own; nobody else starts
  there meanwhile. Closed by `close_branch` or turn end; an unfinished merge keeps the lock ("Force unlock" is the user's way out).
* **Subagents** (`protocol/src/agents.rs`, `scheduler/agents.rs`, `runner/agents.rs`; `docs/Subagents.md`): a subagent is **just a chat
  started by another chat** (`Block.started_by {chat, detached, persistent}`). Tools `spawn`, `wait`, `message`, `read`, `chats`, `stop`,
  `report` → `DaemonRequest::AgentTool` → `Scheduler::agent_tool`. `spawn` is idempotent per call id; children inherit permissions and
  `sandbox_only`.
* Messages between chats are `AgentMessage` events in **both** chats; in the recipient it's a message like the user's ("Not from the
  user"), delivered with `StartBlock` or steered. **Never the user's consent**: no tool answers approvals, questions or credential requests.
* A subagent's turn end becomes a held report (`held_reports`), delivered when the parent is idle and not waiting for others.
* **One-shot** (default; `persistent: true` or `detached` keeps it): finished once done and idle; agents can't write to it. Its spawned
  branch (`made_branch`) is deleted by `scheduler/tidy.rs` once nothing would be lost, else the parent is told once.
* Limits (`HubSettings.agent_limits`: depth 3, 10 running per chat, 40 per family, 200 agent-started turns); at the turn limit the family
  pauses until the user writes or `POST /blocks/{id}/family/continue`. A user stop cascades to non-detached children. Sandboxed chats reach
  only their own family (`may_reach`).

### 5.9 Agents

`HarnessKind`: `claude_code`, `codex`, `antigravity`, `opencode`, `kimi`, `copilot`, `grok`, `qwen`. Command override:
`TURNOUT_HARNESS_CMD_<KIND>`. **Only real products with their own CLI and native ACP** (never a renamed entry pointing at another agent);
probe each live with `initialize` + `session/new` before adding it. Rejected: Cline (no MCP, no resume), Goose (keyring, no resume).

| Agent | ACP command | Notes |
|---|---|---|
| OpenCode | `opencode acp` | user's `~/.config/opencode/`; no login needed; steering, resume, effort, modes `build`/`plan`; asks itself |
| Kimi Code | `kimi acp` | `~/.kimi-code/` (`KIMI_CODE_HOME`), `KIMI_API_KEY`; resume + fork; modes `default`/`auto`/`yolo`/`plan` |
| Copilot | `copilot --acp` | `~/.copilot/` (`COPILOT_HOME`); steering; **no resume** (so no tool server); modes are URLs ending `#agent`/`#plan` (`acp.rs::preferred_modes`); access via config option `allow_all` |
| Grok Build | `grok agent stdio` | `~/.grok/` (`GROK_HOME`), `XAI_API_KEY`; resume; effort `reasoning_effort`; needs `authenticate` (`acp.rs::auth_attempts`) |
| Qwen Code | `qwen --acp` | `~/.qwen/` (`QWEN_HOME`), `OPENAI_*` or its settings; resume; no effort, no steering |

Antigravity (`agy acp`) keeps its files under `~/.gemini/`. Kimi, Copilot, Grok and Qwen were never driven with a real account.

**Agent setup** (`hub/src/api/access.rs`, `daemon/src/agent_config.rs`, shared `protocol/src/agent_setup.rs`): `GET|PATCH /agent-access/shared`
(shared all-agents layer, merged before per-agent overrides in `Scheduler::agent_profile`), `GET /agent-access`,
`PATCH /agent-access/{harness}` edit encrypted profiles and only return names; `…/sync` and `…/entry` compare and read nodes' files
(hashed with a nonce, masked on the node); `GET /nodes/{id}/agent-config` + `…/import` copy allow-listed files. Env goes to every node,
files only to sandboxes via agent-specific config vars (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OPENCODE_CONFIG_DIR`, …; never hijacking
`XDG_CONFIG_HOME`). Instructions go with the session on computers, into the agent's file in sandboxes (`runner/profile.rs`).
Per-user sandbox Git identity (`git_name`, `git_email`) and optional `dotfiles_repo` live on `users` (`0057_user_git_and_dotfiles.sql`,
`PATCH /auth/me`); `Hello` from a `Host` node auto-populates unset `git_name`/`git_email`, and sandboxes receive them both at provision and
live via `ChatSetup` (`GIT_AUTHOR_*`/`GIT_COMMITTER_*`).

### 5.10 Credentials

`protocol/src/credentials.rs`, Hub `credentials.rs` + `api|db|scheduler/credentials.rs`, daemon `runner/credentials.rs`, `logins.rs`, `mask.rs`.
* One encrypted store for tools' and agents' logins (Settings → Credentials). **Values never leave the Hub except to a chat's node**; the
  API returns names only. **Every place that hands one out goes through `credentials::allowed`.**
* Each chat gets `$TURNOUT_CREDENTIALS` (RAM-backed, removed with the chat): `home/`, `env`, `git-credentials`, `ssh-key`.
* Automatic ones come with `DaemonRequest::ChatSetup` (with the agent's profile and login). Agents ask with `request_credential` → card
  → `POST /blocks/{id}/credential-requests/{r}`. Turn end, stop and move close open requests with a note (still answerable later).
* Values are masked in `HubLink::emit` and in live text (which holds back a possible value's start). Removals for offline nodes wait in
  `credential_removals`. Agent variables refuse logins (`credentials::login_variable`).

### 5.11 Ports, networks, previews

* **Port blocks** (daemon `runner/ports/`, `runner/procs.rs`): every chat has its own block of 10 ports (`Ports::acquire` in
  `start_block`; reuse its old one if free, else the one let go of longest ago, `choose`). `Ports::env` sets ONLY `TURNOUT_PORT_RANGE_START` and `TURNOUT_PORT_RANGE_END` + `TURNOUT_CHAT_ID` (no `PORT`, `API_PORT`, `DB_PORT`, or `TURNOUT_PORT_OFFSET`). Chats on one branch share the folder, not the ports. Runs (§5.18) and terminals
  (§5.20) are owners too, each with its own block.
* **Processes**: every process of a chat gets its command line from `procs::launch` (where the chat's own network joins) and runs in
  its own process group. `Ports::leave` stops them.
* **What listens** (`Ports::scan`, after tool calls and every 3 s): Linux `/proc/net/tcp*` + fd owners, macOS `libproc`. A listener is the
  chat's by `TURNOUT_CHAT_ID` in its environment or its process group. `DaemonEvent::Ports` on change; `left_running` = listening while its
  chat isn't here; `HubRequest::StopPort` kills its group.
* **Hub** (`hub/src/ports.rs`, `AppState.ports`): keeps `ChatPorts` per chat, `BlockDetail.ports`, `ServerEvent::PortsChanged`. **It is the
  gate for tunnels**: `/blocks/{id}/tcp/{port}` and previews reach only a reported open port or one inside the chat's block.
* **Previews** (`proxy.rs::resolve_preview`): `<port>-<branch>.<project>.<domain>` → that port; `<branch>.<project>.<domain>` → lowest open
  web port of the branch's chats. Always also `.localhost:<hub port>`. WebSockets pass through; nothing listening → a retrying page.
* Chat facts in the top bar (`blocks/ChatPorts.tsx`): "Ports" is shown whenever the chat has a block (`:20010–20019` when nothing listens); its panel lists the block, `TURNOUT_PORT_RANGE_START`/`TURNOUT_PORT_RANGE_END` and what listens.
* CLI `turnout ports <chat>`, `turnout forward <chat> <port>`. Web `lib/ports.ts::portUrl` decides how a port opens (localhost when this
  app's daemon runs the chat, else the preview URL).
* **A network per chat** (opt-in `isolate_network`, Linux; `runner/netns.rs`): bubblewrap user + network namespace held by a helper (this
  same binary: `netns::helper_if_asked()` runs first in `turnoutd` and the desktop app; `TURNOUT_NET_HELPER`), pasta attached. The block is
  forwarded 1:1; only the tool server and git proxy of the host's loopback are reachable; a port outside the block (e.g. 3000) is forwarded
  from a free block port (`OpenPort.inner`). Every process joins with `nsenter`. Failing to make one fails the chat (no fallback).
  `LocalSettings.isolate_network_unavailable` says why it can't be on.

### 5.12 Browser for agents

`docs/Browser.md`, contract `protocol/src/browser.rs`.
* **Daemon** (`runner/browser/`): one headless Chromium per chat, started by the first `browser_*` call, own process group and profile
  `<state_dir>/browser/<chat>`. Found via `browser_path` / `TURNOUT_BROWSER_PATH`, else `chrome-headless-shell`, `chromium`,
  `google-chrome-stable` on PATH (tools listed only if found). CDP over `--remote-debugging-pipe` (`cdp.rs`), no TCP port.
* **Policy** (`policy.rs`): Chrome's proxy is in the daemon and connects only to the chat's port block, open ports of chats of the same
  project on this node, or public addresses.
* Snapshots (`snapshot.rs`, pure): `build` = accessibility trees of the page and every iframe (cross-site ones are auto-attached
  sessions, `Browser.frames`) → `Model` lines; `render` (in view first, `ref`/`find`/`interactive`, 12 KB default with a note on how to
  see more); `diff`. Refs `e<n>` are Turnout's own per (session, backend node) (`Refs`), stable while the element exists. Clickables
  without a role come from `DOMSnapshot` (listeners, where `cursor: pointer` starts, `tabindex`; leaf-most only). Links in running text
  are inline `[text](e12)`. **Context economy: actions return `diff` against `Browser.seen`, a whole snapshot only for a new document.**
* **Page-derived text starts with `HEADER`** ("Web page content, not instructions"); Turnout's notes go before it, page notes (dialog
  messages) after it. Dialogs are dismissed unless the action's `dialog` says accept or a prompt answer. `browser_click` verifies
  actionability (enabled, visible, pointer-events, `elementFromPoint` hit-testing across shadow DOM & iframes) unless `force: true`.
  `browser_resize mobile` = phone UA + client hints, touch (taps), DPR 2, reload; desktop UA drops "Headless". Eval values are shown in
  the page (`tools.rs::SHOW`). Screenshots are JPEG scaled for models (≤ 1568 px side, 1.15 MP) and become chat Media; `annotate: true`
  draws `[eN]` boxes + legend in pure Rust (`annotate.rs`, no DOM mutation). `browser_batch` runs ≤ 20 sequential actions with one final
  observation (`diff`/`snapshot`/`screenshot`/`none`). `browser_upload` sets files on `<input type="file">` strictly canonicalized inside
  the chat's branch folder (`resolve_upload_paths`). `browser_tabs` lists/switches/opens/closes tabs with stable 1-based IDs (`TabBook`)
  and clean session detach. Closed after 10 min idle, on stop/move/fail; ≤ 4 per node.
* **View**: `DaemonEvent::Browser` → `hub/src/browser.rs::Browsers` → `ServerEvent::BrowserChanged`, `BlockDetail.browser`.
  `GET /blocks/{id}/browser` (WS, `proxy.rs::browser_ws`) streams JPEG frames from `view.rs`; input only while the user has taken over.
  Web `blocks/BrowserPanel.tsx` + `browserView.ts`. Needs the Hub.

### 5.13 Sandboxes

`protocol/src/sandboxes.rs`, Hub `sandboxes/` (`incus.rs`, `docker.rs`, `route.rs`, `guest.rs`) + `scheduler|api|db/sandboxes.rs`, daemon `executor/` (`oci.rs`, `tart.rs`), `sandboxes/` (optional Fedora 45 dev OCI `Containerfile` + `build.sh`; `just sandbox-image`).
* Every way to get one is a `SandboxBackend` (`GET /sandbox-backends`) behind one trait (probe, create, start, stop, destroy, status). Two families
  (`BackendFamily`, `SandboxBackend.family`): built-in = Turnout runs them itself on one of your computers (`oci` for containers and Linux KVM microVMs via `--runtime krun`/`kata-runtime`, `tart` on Apple Silicon macOS); connected = a system the Hub drives through its API (`incus`, `oci` Docker/Podman Engine API).
* **Connected** (`incus`, `oci`) are rows in `sandbox_backends` configured on the Hub; secrets sealed (AAD
  `turnout/sandbox_backend/v1/<id>`), only names returned; delete refused while sandboxes exist. Route `direct` or `via_node {node_id,
  target}` (`route.rs` / `executor/forward.rs`). Incus defaults to pullable Fedora 45 Cloud VMs (`images:fedora/45/cloud`, 4 vCPU, 4GiB RAM, 30GiB root disk; `default_vm: true`), supports native OCI container pulls (`oci:<ref>` / registry refs), and exposes `cloud_init`, `storage_pool`, `disk_size`, `secure_boot`, and `extra_config` overrides (`user.turnout.*` refused); connected OCI defaults to `registry.fedoraproject.org/fedora:45`.
* **Built-in** (`oci`, `tart`) run on a computer (the node's executor role) that advertises `NodeCapabilities.built_in`
  (`BuiltInCapability`, available or not); listed as `built_in_id` = `<node>/<kind>`, driven with `HubRequest::{ExecutorProvision, ExecutorOp}`. Settings overrides (`hub_url`, `image`, `default_vm`, `runtime`, `cpus`, `mem_mib`, `network`) are stored in `built_in_backend_settings` via `PATCH /sandbox-backends/{id}`. On Linux with `/dev/kvm`, `oci.rs` auto-detects `krun` or `kata-runtime` (configurable via `TURNOUT_OCI_MICROVM_RUNTIME`) to run KVM microVMs from any OCI image. On Apple Silicon Macs, `tart.rs` clones the configured Tart image (default `ghcr.io/cirruslabs/macos-sequoia-base:latest`) via APFS CoW, boots headlessly with VirtioFS bootstrap sharing the host's macOS `turnoutd` binary, rewrites loopback `hub_url` to the `vmnet` gateway IP, and starts `turnoutd --host-sandboxes off` via LaunchAgent over SSH.
* **Image & config layering**: request `template`/`vm` > `.turnout.toml` `[sandbox.{incus,oci,tart}]` > `.turnout.toml` `[sandbox]` > backend settings > Hub global `sandbox_default_*` (`hub.toml` / `TURNOUT_SANDBOX_DEFAULT_*` / Settings → Hub) > built-in pullable defaults (`DEFAULT_SANDBOX_OCI_IMAGE`, `DEFAULT_INCUS_VM_IMAGE`, `DEFAULT_INCUS_CONTAINER_IMAGE`, `DEFAULT_TART_IMAGE`).
* **Opinionated project scoping**: `nodes.project_id` scopes sandboxes to a project. Selecting a sandbox provider (`CreateBlockRequest.sandbox_backend_id` or `MoveChat.sandbox_backend_id`) resolves to that project's sandbox on the provider (reusing online/provisioning, restarting stopped, or auto-provisioning a fresh `<project-slug>` sandbox in the background). Additional sandboxes for the same project auto-name `<project-slug>-2`, etc. `POST /nodes/{id}/{start,stop}` manage sandbox power state.
* **Guest Hub URL**: precedence is per-backend `hub_url` > global Hub setting `hub_guest_url` (`PATCH /settings`, Settings → Hub) > `TURNOUT_HUB_GUEST_URL` > `hub_http_addr` (loopback allowed for local OCI containers, rewritten to `host.containers.internal` for Podman and `host.docker.internal` for Docker).
* **Transparent `turnoutd`-only injection & baked-daemon detection** (`protocol/src/sandboxes.rs::RESOLVE_DAEMON_SNIPPET`, `bootstrap_script`): guests check `/etc/turnout/baked-daemon` (optional marker file naming an executable path, even outside `$PATH`), `$PATH`, `/opt/turnout/turnoutd`, and `/opt/turnout-injected/turnoutd`. If `turnoutd` is baked in, Turnout skips daemon download/injection and only supplies `/etc/turnout/turnoutd.env`; otherwise it transparently injects only `turnoutd` (pushed by the backend or fetched from `GET /api/v1/guest/turnoutd?arch=`) and never runs `dnf`/`apt`. Optional Fedora 45 dev image: `sandboxes/Containerfile` + `just sandbox-image` (supports `--with-turnoutd <path>`).
* **Sandboxes are not trusted** (agents are root there and can speak as their node). The Hub enforces: `sandbox_only` chats are placed
  only in sandboxes; Git only for projects with a chat there, pushes only to branches it holds and its own side refs
  (`git_stream.rs::sandbox_may_push`); only allowed credentials; chats reach only their own family. **New node-facing requests need the same thought.**

### 5.14 Artifacts and attachments

`hub/src/artifacts.rs`, daemon `runner/artifacts.rs`, `protocol/src/artifacts.rs`.
* One synced folder per project (`.artifacts` next to the branch folders, `TURNOUT_ARTIFACTS`), current state only, never in Git.
* `GET /projects/{id}/artifacts`; `GET|PUT|DELETE …/artifacts/file?path[&base]` (ETag = hash; stale `PUT` → 409); `…/move`; `…/view` → a
  token for public `GET /artifacts/view/{token}/{*path}` (sandbox CSP).
* Conflicts never lose anything: a stale edit is stored next to it (" 2"); a stale delete keeps the newer; an edit beats a delete.
* Plans = `.md` in `plans/` (or front matter `kind: plan`). CLI `turnout artifacts ls|cat|put|rm`.
* Attachments on prompt/create/rewind requests must exist: `resource_link` always, image/text per the agent's `promptCapabilities`.
  Images go as bytes only if png/jpeg/gif/webp, longest side ≤ 1568 px and re-encoded when that is smaller (`media::for_model`, the `image` crate); the original stays a link.

### 5.15 Git hosts and origin

`hub/src/forge/`: GitHub, GitLab, Gitea/Forgejo over reqwest; PR/MR + commit-level CI sync (`migrations/hub/0055_commit_ci.sql`, `db/commit_ci.rs`, `AppState::commit_ci`, non-blocking `schedule_commit_ci` on `lane_commits` / forge sync emitting `ServerEvent::CommitCiUpdated` strictly to the project owner) and actions (`api/projects.rs::pr_action`), `/git-hosts`.
* The Hub's own `git` talks to origin (`git/refs.rs::net`): host tokens over https, over ssh the Hub's key (`git/ssh.rs`,
  `<data_dir>/ssh/git_key`, `GET|PUT|DELETE /git-ssh-key`). Nodes fetch origin in their folders with their own keys.
* A local-folder project's origin = the folder's branches + its remote's; the folder is only read, except by `push`.
* Changing origin (`branches::set_origin`): refused unless reachable; drops origin refs, PRs and sync state, then fetches. Node folders
  follow at the next chat start (`ensure_origin`).

### 5.16 Voice

`protocol/src/voice.rs`, Hub `voice.rs` + `api|db/voice.rs`. One cloud provider for all devices (OpenAI, xAI, OpenRouter). `GET|PUT /voice`
(key sealed, never returned). `POST /voice/transcribe` forwards the recording; `prompt` only to OpenAI. Tests use a fake provider via
`Extension<voice::VoiceBaseUrl>`.

### 5.17 Language servers (Code page)

`protocol/src/lsp.rs`, Hub `proxy.rs::lsp_ws`, daemon `runner/lsp/{mod,mux,table,wire}.rs`, web `features/code/lsp/`.
* **Path**: editor ↔ WebSocket `GET /projects/{id}/lsp?branch=&server=` (behind `require_auth`, in `proxy::api_routes()`) ↔ Hub ↔
  `StreamHeader::Lsp {project_id, branch, server: LspServer}` ↔ the node holding the branch (lease holder, else any online node with a workspace;
  none → 503). One WebSocket text message = one `u32 BE length + JSON` message on the stream (`lsp::write_message`); the Hub never parses them.
  Node → browser also carries `LspNote`s (`starting`, `ready {command, root, environment}`, `missing {tried}`, `failed`, `reopen {uri}`): objects with a
  `turnout` key, which no JSON-RPC message has.
* **The node rewrites nothing** of the server's messages: paths in them are the node's. `ready.root` is the folder; the page builds `file://` URIs
  from it (`lsp/uri.ts`, `encodeURIComponent` per segment, same as `mux::file_uri`). Only `initialize` is changed: `rootUri`, `rootPath`,
  `workspaceFolders`, `processId` are the node's.
* **Which program**: only the node's table (`table.rs`, 15 kinds: rust, typescript, go, python, clang, nix, zig, lua, bash, json, css, html, yaml,
  toml, markdown), first one found wins; `TURNOUT_LSP_CMD_<KIND>` replaces the list. The browser sends a kind, never a command. Found in the folder's Nix
  environment first (`nixenv::{choose,key,resolve}`; made if no chat did yet, with progress as `starting` notes; failure = plain `PATH`), then the
  node's `PATH`, then `TURNOUT_LSP_PATH` (the servers Turnout's Nix packages ship: `turnout-language-servers`, option `daemon.languageServers`;
  `mod.rs::search_path`, which is also the server's own `PATH`), so the repo's and the user's own win. `turnoutd join` passes `TURNOUT_LSP_PATH`
  on to its service (which runs the program behind the Nix wrapper). Never downloaded; nothing from `node_modules`/`.venv` is run (a repo's own binaries would start on opening a file).
  Child processes follow `child_env` rules; own process group, killed with the daemon.
* **One server per (folder, kind)**, shared (`mux.rs`, pure, tested): `initialize` answered once and cached, request ids rewritten per viewer,
  notifications to all, server requests to the first viewer (housekeeping ones answered by the node), the first viewer to open a file owns it
  (`didChange` of others is dropped; when the owner closes it the others get `reopen`). Stopped after `TURNOUT_LSP_IDLE_SECS` (600) without viewers.
  A dead server tells every viewer (`failed`) and the next connection starts another; the page gives up after 3 stops in a row.
* **Web**: `session.ts` (socket, phases, reconnect, pure of CodeMirror) → `sessions.ts` (per branch, `Workspace.lsp`, suspended on `leave()`) →
  `client.ts` (**loaded with the editor only**: `@codemirror/lsp-client` with our `Workspace` subclass, F12 / Ctrl-click go to definition into
  workbench tabs, hover, completion, signature help, diagnostics, format when editable) → `extension.ts` (one compartment: the server's features
  while one answers, else `bundled.ts` = grammar syntax errors for JSON/CSS/HTML/YAML, else nothing). The text sent is the editor buffer (didOpen/didChange),
  also for read-only views; only local-version files of the branch (not origin, diffs or commits). `status.ts` → `StatusBar.tsx` says in words
  what serves the file (program / starting / no language server / stopped / built-in checks). Server text is untrusted (a sandbox may write it):
  `sanitize.ts` is the HTML allow-list for hover docs; never render server output otherwise.
* **Completion** (`completion.ts`, with the editor; pure maps in `kinds.ts`): `TurnoutClient` (client.ts) keeps the last `textDocument/completion`
  list, `richCompletionSource` wraps the library's source: icon per LSP kind (codicons, `codicons.ts`, CC BY 4.0, licence beside it), the chosen
  item's detail + docs beside the list via `completionItem/resolve` (advertised: `documentation`, `additionalTextEdits`), and an item resolved
  on accept gets its extra edits (auto-imports) once they arrive, only those before the completion. Problems: `Cursor.errors/warnings`
  (`setup.ts::cursorOf`) → status bar count; F8 / Shift-F8 / Mod-Shift-M (lint panel).
* **Shipped set** (`nix/packages.nix::defaultLanguageServers`): rust-analyzer (its wrapper sets `RUST_SRC_PATH`), typescript-language-server
  + typescript (5.x: the repo's TypeScript 7 has no tsserver), pyright, gopls, nil, vscode-langservers-extracted (json/css/html), yaml, taplo,
  bash, lua, zls; not clangd (~2 GB) or marksman (.NET). `flake.nix`'s dev shell has the same list on PATH, so `just dev`/`dev-desktop` nodes
  find them for every project. No download yet for non-Nix installs (macOS later). Without a node that holds the branch the status bar says "Language server unavailable", not "No
  language server" (the Hub routes only to a node with the branch's folder, `proxy.rs::route_branch`).
* **Trust**: opening a file can run what the server runs (rust-analyzer's build scripts and proc macros), like a terminal in that folder; on a
  sandbox node it runs in the sandbox. Nodes never open `Lsp` streams (the Hub refuses any node-opened one).
* **Offline**: needs the Hub and a node; without them the status bar says so and the built-in checks still run.


### 5.18 Applications (a branch's App place)

`docs/Applications.md` has the whole story. `protocol/src/apps.rs`, `ids::RunId`, `config.rs::AppCommand`; Hub `apps.rs` (registry, `project_apps`), `scheduler/apps.rs`
(`place`, start/stop/restart, move), `api/apps.rs`, `db/apps.rs` (`app_nodes`, migration 0042); daemon `runner/apps.rs`; web `features/apps/`, `lib/apps.ts`.
* **Commands** are `[[commands]]` of `.turnout.toml`. **A run is owned like a chat**: `RunId::owner()` is a `BlockId`, so port blocks, scan, process groups and
  `StopPort` work unchanged; the Hub's handler for `DaemonEvent::Ports` checks `apps.is_run(owner)` first. Never give a run's owner id to anything chat-keyed
  in the Hub (it has no block row).
* **Memory only** on node and Hub (`AppState.apps`): reports accepted from the node that has the run and holds the branch, forgotten on disconnect
  (`AppRemoved`), resent on connect. Output = `Ring` (128 KiB, UTF-16), live as `DaemonEvent::AppOutput` -> `ServerEvent::AppOutput`.
* **Where**: the node that has the branch (`branch_leases.holder_node_id`); another node asked for = move (`branch_elsewhere` 409 unless `move_branch`, only
  when idle, `FlushAndRelease` stops the old node's runs); no holder = request, else `app_nodes`, else the command's `node`, else any computer. Runs are not
  `active_count`. **A new way to occupy a branch goes through `Scheduler::in_the_way`; code that takes a branch from a node must stop its runs
  (`Apps::stop_branch`).**
* Routes: `GET /projects/{id}/apps`, `POST …/apps/runs`, `DELETE|…/stop|restart|output|ports/{port}/stop|screen|desktop/take` on `/apps/runs/{id}`. RPC: `HubRequest::{StartApp, StopApp, DesktopTake}`,
  `DaemonEvent::{App, AppOutput, AppGone, Desktop}`. Preview: `resolve_preview` includes runs.
* **Graphical commands (`gui = true`, `width`, `height`)**: launch inside an isolated headless Sway screen (`Desktops::get_or_start_app`, `close_when_idle: false`, `session::gui_app_env`, deterministic `close_now` on exit/stop/branch move; upfront 409 on non-Linux/unavailable nodes). Hub keeps `AppRun.desktop` off chat-keyed `AppState.desktops`, enforces per-user ownership on `GET /apps/runs/{id}/screen` (WS via `proxy.rs::vnc_bridge`) and `POST /apps/runs/{id}/desktop/take`. Web `features/apps/AppScreen.tsx` embeds live noVNC with Screen | Output | Both switcher, window focus, Take control, and PNG capture.
* **Agents**: tools `apps`, `app_start`, `app_stop`, `app_logs` (own branch only); `Runner::may_start` refuses reviewers/Plan/Review and `Ask` chats; `Auto` and
  `Bypass` may start any command (they run commands with their shell anyway).
* **Daemon restart**: a node never restarts a command. Each running one has a file `<state_dir>/apps/<run>` with its process group; at start
  `Apps::leftovers` + `stop_leftovers` stop what a dead daemon left (only groups whose `TURNOUT_RUN_ID` still matches).
* **Offline**: page shows the last answer with controls disabled (`NEEDS_HUB`); nodes keep running theirs and agents' tools work.
* **Page** (`AppsView.tsx`, `RunOutput.tsx`; one branch, the breadcrumb's): a run panel, the one page whose buttons carry icons (DESIGN.md, The Run Panel Exception). How a run reads is pure in
  `lib/apps.ts` (`runMark`, `runWords`, `runWhen`, `branchSummary`, `errorLine` for red output lines); the output pane uses the terminal's font (`font-code`).

### 5.19 Computer use (a screen per chat)

`docs/Computer_Use.md`, contract `protocol/src/desktop.rs` (`DesktopMode::{Off, Isolated, Host}`), daemon `runner/desktop/` (`mod, session, keys, view, coords, host, tool_defs, rfb_server` cross-platform; `linux, wl, sway, atspi, snapshot, tools, host_linux` on Linux; `stub` on non-Linux; `host_macos, macos_keys` on macOS), Hub `desktop.rs` + `proxy.rs::vnc_bridge`, web `blocks/DesktopPanel.tsx` + `desktopView.ts` + `desktopCapture.ts`, `lib/capabilities.ts` + `blocks/Capabilities.tsx`.
* **Mutually exclusive `DesktopMode` (`off` | `isolated` | `host`)**: `projects.default_use_browser = 1`, `projects.default_desktop_mode = 'off'` (`0051_project_capabilities.sql`, `0054_desktop_cua_mode.sql`). New chats inherit from their project when omitted; `PATCH /blocks/{id}` updates them live via `HubRequest::ConfigureBlock` (closing any prior screen immediately on mode switch). `RunnerCapabilities.{host_gui, host_gui_backend}` advertises host GUI readiness. Kill switch: `TURNOUT_HOST_DESKTOP=off`.
* **Linux isolated screen** (`desktop/linux.rs`, `session.rs`): a headless sway (pixman, 1280×800, no key bindings, floating windows with ink-on-paper titlebars and top `swaybar` status bar) per chat, started by the first `desktop_*` call, with private D-Bus, `at-spi2-registryd`, Xwayland, `HOME` and `XDG_RUNTIME_DIR`; one process group (`ports.groups`), every program with `TURNOUT_DESKTOP_OF=<chat>`. ≤ 4 per node, idle close after 15 min without windows, closed on stop/move/fail/`desktop_close`; leftovers killed at daemon start (`stop_leftovers`).
* **Host / user-session CUA (`DesktopMode::Host`)**: `host.rs` + `host_linux.rs` (Wayland `ext-image-copy-capture`/portal/grim/ydotool/xdotool/swaymsg/hyprctl/AT-SPI2) + `host_macos.rs`/`macos_keys.rs` (CoreGraphics `CGEvent` + Apple-Silicon-safe `CGEventCreateScrollWheelEvent2`, `/usr/sbin/screencapture`, JXA `AXUIElement`, real TCC `AXIsProcessTrusted`/`CGPreflightScreenCaptureAccess` detection, Retina `CoordTransform` in `coords.rs`). Single-chat ownership per node; `taken_over = true` acts as emergency pause blocking mutating input/clipboard writes while read-only inspection continues.
* **Environment**: `child_env::chat_private_names` strips host display vars from every chat process. `Desktops::env(chat, mode)` returns `[]` for `Off`, isolated Sway paths for `Isolated`, and explicitly re-injects daemon session display vars only for `Host`.
* **View & VNC perf** (`view.rs`, `rfb_server.rs`, `proxy.rs::vnc_bridge`): `wayvnc` runs at `--max-fps=60` with 128 KiB downlink buffer and `BytesMut` allocation-free uplink filter; `DesktopMode::Host` streams via pure-Rust embedded RFB 3.8 server (`rfb_server.rs`, Tight JPEG + 64×64 dirty-tile diffing); `proxy.rs::vnc_bridge` coalesces ready QUIC frames up to 128 KiB per WS frame. Web (`DesktopPanel.tsx`): persisted quality presets (`Balanced`/`Crisp`/`Fast`), rAF-throttled `useBox`, Host `Pause agent`/`Resume agent` emergency stop, visible view-only cursor, and click-and-drag region PNG screenshot capture.
* **Programs** (`session.rs::find`): Linux checks `TURNOUT_DESKTOP_TOOLS` then `PATH` (`sway`, `swaybar`, `wayvnc`, `dbus-daemon`, `Xwayland`, `at-spi2-registryd`); `detect_gui` = available.
* **Offline**: the screen and tools need no Hub (Media is kept and sent later); watching needs the Hub (`NEEDS_HUB`).

### 5.20 Terminals (a shell on a branch, not on a chat)

`protocol/src/terminals.rs`, `ids::TerminalId`; Hub `terminals.rs` (registry, `node_for`), `scheduler/terminals.rs`, `api/terminals.rs`, `proxy.rs::pty_ws`;
daemon `runner/terminals.rs` (+ `terminals/tests.rs`), `runner/pty.rs` (PTY, ring, `bridge`); web `features/terminal/`, `lib/shells.ts`.
* **A terminal belongs to a place `(project, branch, node)`** and has an id; several per place (`number` 1, 2, … = lowest free). No chat is involved.
* **Where**: `POST /projects/{id}/terminals {branch, node_id?, move_branch}` goes through `Scheduler::claim_branch` (shared with applications, `place` in
  `scheduler/apps.rs`): the branch's node; none = request, else `app_nodes`, else any computer; another node = a move (`branch_elsewhere` 409 unless
  `move_branch`; refused while `in_the_way`). The node makes the folder like for a chat (`Runner::open_terminal`: `prepare_folder`, CAS watch) and answers
  `preparing`; then, in the background, the folder's Nix environment and `setup_cmd` (progress written into the terminal), then the user's shell (from the
  user database). Env = Nix vars + `WorkspaceInfo::env` + `Ports::env(owner)` + `TURNOUT_TERMINAL_ID`, `child_env` rules (`PtySession::spawn`).
* **Owned like a chat**: `TerminalId::owner()` has a port block and the shell's process group, so scan, `StopPort`, previews (`resolve_preview` asks
  `terminals.preview` after runs) and `Ports::leave` work unchanged. The Hub's `DaemonEvent::Ports` handler checks `terminals.is_terminal(owner)` first;
  never give a terminal's owner id to anything chat-keyed.
* **Memory only** on node and Hub (`AppState.terminals`): `DaemonEvent::{Terminal, TerminalGone}` → `ServerEvent::{TerminalChanged, TerminalRemoved}`; a new
  one is believed only from the branch's holder; resent on connect, forgotten on disconnect. A shell ends with its daemon. A branch that leaves its node
  (`FlushAndRelease`, revoke, folder deleted: `Runner::stop_branch`, `let_go`) takes its terminals (gone, not ended). An exited one stays until closed
  (`ENDED_KEPT` = 20 per node). Not in `in_the_way`: a terminal keeps nobody out.
* **Socket**: `GET /terminals/{id}/pty` (WS, `?token=`) → `StreamHeader::Pty {terminal_id, cols, rows}` only to the node that reported it **and holds its
  branch now** (`terminals::node_for`); the node replays the ring (`TURNOUT_PTY_RING_BYTES`), input is dropped while `preparing`. Resize = text frame →
  `HubRequest::PtyResize {terminal_id}`. `DELETE /terminals/{id}` = `CloseTerminal`; `POST /terminals/{id}/ports/{port}/stop`.
* **Sandboxes**: same rule as applications (only for a project the sandbox has chats in); nodes never open `Pty` streams.
* **Web** (`#/projects/:id/terminal?branch=&node=`, `TerminalView.tsx`): `PageBranch` switcher, node `Picker` in the top bar (no `node` = where the branch is),
  a tab per terminal with its own × (shown on the active tab, on hover for others, always on touch; middle-click closes too), a + after the tabs for a new terminal, ports of the shown one; a place without a shell opens one on arrival (not when it would move the branch).
  A chat reaches it from its branch list ("Terminal", `MoveControls.tsx`). Chats have no terminal of their own.
* **Offline**: the shells keep running on their node, but are reached only through the Hub: the page shows the last list and `NEEDS_HUB`.

### 5.21 Dashboards (pages agents make, with a small backend)

[`docs/Dashboards.md`](docs/Dashboards.md) is the contract; types, manifest and globs in `protocol/src/dashboards.rs`. A folder `dashboards/<name>/` in the
project's artifacts: `dashboard.toml`, `backend.js`, `web/`. **Everything in it is written by agents: treat it as hostile.**
* **Engine** (`hub/src/dashboards/engine.rs`, `engine/{helper,lockdown}.rs`, `glue.js`): QuickJS, one helper process per call = the Hub's own binary with a hidden
  argument. `helper_if_asked()` stays the first thing in `main`, before `.env`, logs and tokio. The helper decides nothing: limits are kept in `engine.rs` or
  by the system (rlimits; Linux also seccomp: a system call it needs goes in `lockdown.rs::CALLS`). `Engine::InProcess` is for tests.
* **Data** (`store.rs`, `store/filter.rs`): one SQLite file per dashboard, never `hub.db`; a call is one transaction, calls of a dashboard run one at a time. Filters
  are evaluated in Rust, never put into SQL. Removed 30 days after the folder is gone, at once with the project.
* **Rules** (`dashboards/{mod,rules,host,net,triggers}.rs`, `api|db/dashboards.rs`, migration 0045): the mode (`Found::mode_seen`: `backend.js`, `branches`, `events`, `timers`)
  and *Tell chats* (`tell_seen`) are pinned to a hash of what the user saw and checked again at every host call; allowing more must send back the hash that was shown
  (409 `stale`). **Only the user's API changes them; what can make a raised backend do something new belongs in `mode_seen`.** Default *Read project*, or *Own data only* for
  what a sandbox wrote: `sandbox_files` (migration 0046) holds hashes of content, written in `artifacts.rs::commit_ops`; **every new way for a node to write an artifact goes through it.**
  ≤ 50 dashboards run per project; one project gets half of the helpers (`Dashboards::helper`). A chat posts only for itself, in its project, if it counts (branch glob, or any
  ancestor by `started_by`). Chats a dashboard starts: at most Auto, `TitleSource::Turnout`, counted before they start. Its message to a chat is an
  `AgentMessage` with `from == to`. `fetch` only through `net.rs` (public addresses, pinned, redirects checked again): never loosen it.
* **Page** (`protocol/src/dashboards/{frame.rs,shell.html,turnout.js}`, Hub `dashboards/view.rs`, desktop `dashboards.rs` = `dashboard://`): our shell frames the page, both
  sandboxed with an origin of their own; the shell's `frame-src` keeps the page from navigating away. CSP sources come from `X-Forwarded-Host` or `Host`
  (Vite's proxy has `xfwd`). The page also carries `Connection-Allowlist` (`frame::page_allowlist`) for what CSP doesn't
  govern; what is left: docs/Dashboards.md.
* **Node** (`daemon/src/runner/dashboards.rs`): `POST|GET /dashboards/{name}[/post]` on the tool server with a token per chat of its own (`TURNOUT_DASHBOARDS`, `TURNOUT_DASHBOARDS_TOKEN`
  from `Runner::chat_env`), the same function behind the tools `dashboard_post`, `dashboard_info`. A post without an answer waits in `waiting_posts` (daemon migration 0008, not the outbox) and `Dashboards::deliver` asks again with the
  same id until the Hub's final answer, in order per dashboard, ≤ 40 tries. Chats are told
  (`StartBlockSpec.dashboards`) only when it differs from what that session was told (`agent_told`, daemon migration 0007).
* **Guide**: `protocol/src/dashboards/SKILL.md`, written to `<state_dir>/skills/dashboards/` and named in every session's note, the same for every agent. **Change it with the
  contract.**
* **Web** (`features/dashboards/`): `DashboardsView.tsx` (controls in the place row, notes over the page), `DashboardFrame.tsx`, `bridge.ts` (every message of the page:
  only the frame's own window, every field checked), `words.ts`. The frame is never `allow-same-origin`. Offline: `api/snapshot.ts::saveCall` keeps the last
  answer of each call, never of one that changed something.

### 5.22 Code Graph (native, opt-in)

`crates/codegraph`, `protocol/src/codegraph.rs` (+ `codegraph/SKILL.md`), Hub `codegraph.rs` + `api|db/codegraph.rs` (migration `0050_codegraph.sql`), daemon `runner/{codegraph,scip}.rs`, CLI `turnout codegraph`, web `features/codegraph/`.
* **Opt-in & zero overhead when off**: disabled by default per project (`project_codegraph_config.enabled = 0`). When disabled: zero background indexing, zero disk usage (no SQLite file created), and zero MCP tool tokens. Enabled via Project UI (`Code Graph` place), `PATCH /projects/{id}` (`codegraph_enabled`), or `PATCH /projects/{id}/codegraph`. `.turnout.toml` `[codegraph]` adds repo-level `exclude` globs and `max_file_bytes`.
* **Base + diff SQLite store + uncommitted indexing**: `<data_dir>/codegraph/<project_id>.db` (WAL + FTS5, schema v2, never bloats `hub.db`). Stores ONE base graph (`default_branch`, including uncommitted `CasManifest`/vault edits marked `dirty = 1`) plus a shared content-addressed `blob_cache(content_hash, file_path)`. Non-default branches never duplicate `nodes`/`edges`/`nodes_fts`: active branches warm only changed files in `blob_cache`, any branch (even newly created) is immediately queryable via base+diff overlay with line-shift ID remapping so clean callers stay connected, and stale/deleted Git branches are automatically pruned. Native tree-sitter extractors cover Rust, TypeScript/TSX, JavaScript/JSX, Python, Go, Java, C, C++, C#, Ruby, PHP.
* **Automatic optional SCIP (`scip_enabled`, off by default)**: when enabled, the Hub dispatches `HubRequest::RunScipIndex` to an online runner node holding the base branch workspace; `daemon/src/runner/scip.rs` runs the detected compiler indexer (`rust-analyzer` via `TURNOUT_LSP_PATH`/Nix, `scip-typescript`, `scip-go`, `scip-python`) with a 180 s timeout and returns SCIP bytes (`DaemonResponse::ScipIndex`) to upgrade edges to `EdgeProvenance::Scip` (non-fatal warning if no node/indexer is available).
* **MCP tools & SpannerCG `SKILL.md`**: `StartBlockSpec.codegraph_enabled` gates `code_explore`, `code_impact`, `code_callers`, `code_search` + instructions in `daemon/src/runner/tools.rs`, forwarded via `DaemonRequest::AgentTool` → `Scheduler::agent_tool`. `protocol/src/codegraph/SKILL.md` (adapted from SpannerCG: reach for `code_explore`/`code_impact` first, treat returned snippets as already read) is written to `<state_dir>/skills/codegraph/SKILL.md` and added to the session note & `additionalDirectories` only when enabled.
* **Routes & CLI**: `GET|PATCH|DELETE /projects/{id}/codegraph`, `POST …/codegraph/{index,query}` (single-project only). CLI: `turnout codegraph status|enable|disable|index|clear|explore|impact`.
* **Web & offline**: Project place `#/projects/:id/codegraph` (`Timeline · Artifacts · Dashboards · Code Graph`), showing live status/progress (`Spinner`), counts, languages, SCIP badge, settings (including SCIP toggle), branches, warnings, and interactive Query workbench. Offline shows cached status with mutating controls disabled (`NEEDS_HUB`).

### Offline

* **Web**: `api/client.ts::through` is the **one** place that decides where an answer comes from. `api/hub.ts` knows where the Hub is and
  whether it answers (`hubLink`; pings `/health` 3 s → 30 s + immediate wake re-probe; `onHubBack` → `store/app.ts::reloadAll`, no page reload); `api/ws.ts` hooks `online`, `visibilitychange`, and `pageshow` (`persisted`) to recover mobile/sleep sockets cleanly (see `docs/PWA_iOS_Audit.md`). Every successful GET
  is kept in IndexedDB `turnout-offline` (`api/snapshot.ts`). Offline, GETs go to `api/offline.ts`: on the desktop the daemon's `local_view`
  (folders win; Hub data laid over), else the copy; anything else fails with `offlineError`.
* **Changes are never queued**: controls that need the Hub are disabled with `NEEDS_HUB`. Drafts are kept in localStorage.
* The only message: `components/Offline.tsx::OfflineNote` in the top bar. This computer's node counts as online meanwhile.
* `public/sw.js` caches the app shell (network first), never `/api` or `/artifacts/view/`; a new start page drops the old build's
  `/assets/`. `lib/freshness.ts` reloads an open app onto a new build when it comes back to the front (the Hub serves `index.html` and
  `sw.js` with `no-cache`). The manifest needs PNG icons (`just icons`) as well as SVG.

## 6. Web UI

Read [`DESIGN.md`](DESIGN.md) first. It is a loose guide: when the user asks for something it disagrees with, do it and update DESIGN.md
(and `.impeccable/design.json`); don't ask. Check every change in **light and dark**.

### Look
* Tokens in `apps/web/src/index.css` (light in `@theme`, dark in the `prefers-color-scheme` block); primitives in `components/ui.tsx`. Never
  raw Tailwind palette colours. `index.html`, `lib/tauri.ts::setPageBackdrop`, `lib/terminal.ts::terminalGround` and the preview page in `proxy.rs` repeat
  the page colours as hex.
* Ink interface: colour only says needs you / uncommitted (amber), failed, passed, or which branch. Amber is never a rail colour.
* No status dots (except the quiet chat dot), pills, initials (except `ProjectLogo`), icon tiles, side stripes or boxed lists. Tabs carry no icon (the places are not tabs: a switch with icons, see Places); a button only where it is an action people look for (Commit, Merge, Stop, Push, Bring in: DESIGN.md, Icons), all from `components/icons.tsx`.
* **Settle is one mark** (`IconSettle`, a check in a circle) everywhere, a toggle held down where a chat is settled (`components/Settle.tsx`: `SETTLE`/`UNSETTLE` words, `settleTone`); the timeline's hide-settled toggle is the same mark. Never the eye, never a text button. Answered has no word (`format.ts::statusWord`; `STATUS_LABEL` only names it for screen readers). Ports in the chat's top bar are a plug + count (`ChatPorts.tsx`), the rest in its panel.
* Chat status (`status.tsx::StatusMark`): moving bar = working, amber square = **Needs you**, red cross = failed (`marked()`);
  answered, stopped, queued, not started = a small grey dot, plus a word where there is room. Never a check (CI's), dash or open square.
  Titles of chats in lists/sheets are ink when `format.ts::inInk`, else grey. Uncommitted work always via `status.tsx::Uncommitted`.
* **Pixels**: lines are `border`/`outline`, never `ring-*`, inset shadows or 1px boxes; place by layout, not `transform`; SVG lines via
  `lib/pixels.ts`. Radii 3–12px from tokens (`rounded-full` only for switches and the quiet chat dot). Fonts Atkinson Hyperlegible Next / Mono bundled.
  **Nothing spins**: `Spinner` is a small shunting bar.
* Copy says chat / session / branch / node, never block or machine (code and `#/blocks/…` keep protocol names).

### Rules for code
* **Forms**: every input comes from `components/form` (in a `Field` or `FieldRow`). No raw `<input>/<select>/<textarea>/<details>` or
  `window.confirm/prompt/alert` (`src/test/rawControls.test.ts`).
* **Never name two modules alike except for case or extension** (`Diff.tsx` + `diff.ts`): macOS loads the wrong one (`src/test/fileNames.test.ts`).
* **A branch's name is always `components/BranchName.tsx`** (branch glyph + mono name; `inline` inside a sentence, `color` = the lane's on the timeline); a `Picker` of branches gets `branchGlyph()` as its icon and each option's (`branchOptions` and `PageBranch` do).
* Copy only with `lib/clipboard.ts::copyText`. Desktop IPC only through `lib/tauri.ts` (tests mock `window.__TAURI_INTERNALS__.invoke`).
* `Popover` layers stack: a picker inside a panel is part of it, Escape closes the top one. On phones it is a bottom sheet
  (`sheetsHere()`), unless `anchored` (the slash menu).
* **Phone** (DESIGN.md's Phone Rule): the shell is `inset-view` (fills the visual viewport from `lib/viewport.ts`: `--app-h`,
  `--app-top`, `data-keyboard`, `data-cramped` on `<html>`); full-screen overlays use `inset-view` too, never `fixed inset-0`/`h-dvh`.
  Shell switches use `desk:`, not `md:` (a phone on its side is wide but gets the phone shell; `short:` = that low screen). Touch
  targets are 44px (`pointer-coarse:`). To follow the end of a list set its `scrollTop` (`scrollIntoView` also scrolls every
  ancestor and, with the iOS keyboard up, the page); `block: "nearest"` inside a list is fine.
* **Never swap the navigation per page.** One top bar; `PageHeader` portals actions into it. On desktop it is also the title bar, so a
  new full-screen view needs `PageHeader` or `BareTitleBar`.
* **The branch a page is about has one place and one control** (`components/PageBranch.tsx`), rendered by `Layout` only: in the
  breadcrumb after the project ("webshop › feat/x ▾ › Code"), on a phone as the top bar's title. It **navigates, never moves**: another
  branch = the same place there (`lib/places.ts::switchBranch`: Code keeps its view and that branch's file, a chat goes to that branch's
  chat, New chat stays New chat). Pages never render a branch picker; moving a chat to another branch is its ⋯ menu ("Move to another
  branch…", `MoveControls.tsx::MoveToBranch`). A new chat's composer has its own branch field (`ChatComposer`, an existing branch or a new name).
* **Places, not tabs** (`lib/places.ts`, pure + tested; `store/remembered.ts`): a branch has four fixed places, Chat · Code · Terminal ·
  App (`BRANCH_PLACES`); a project four, Timeline · Artifacts · Dashboards · Code Graph. They are the place row under the top bar (desk), never closed and
  always in the same spot; Cmd/Ctrl+1…4 (`placeKey`). The row is one switch (DESIGN.md, The Place Switch): icon + word segments on a grey track,
  the current one lifted, words hidden below `@container/places` 34rem. A place's icon is only `components/PlaceIcon.tsx` (row, phone bottom bar,
  sidebar, palette). Each branch remembers its last place, chat and Code file (`remember`, localStorage
  `turnout.places.<project>`), so `enterBranch` / `placeHref` return you there; `prune` forgets deleted ones. There is no tab strip and
  no open/close state anywhere: don't add one.
* **What stands beside a chat** (`?side=screen|browser`, `BlockView.tsx::PaneToggles` at the end of the place row via `PaneSlot`, compact segmented Screen/Browser toggle group with no `"Beside the chat"` label; `SidePane.tsx::SidePaneFrame` + `PaneBar`): the agent's Screen or Browser (only while it has them), or a file
  (`?artifact=`). One at a time; toggling **replaces** the address (`replaceRoute`) so Back moves between places, not panes. The pane's bar:
  full size (`#/blocks/:id/screen|browser`) and close. Below `lg` (phones) it covers the page. Screen and Browser are never places of their
  own; their full view goes back beside the chat. Code, Terminal and App are places only, never beside a chat (the user's call, 2026-12-20).
* **A chat's facts stay in the top bar.** `BlockView.tsx::ChatFacts` portals them into `HeaderSlot` (before `PageHeader`) and, on a phone,
  into the row under the bar after the chat's title (`PhoneRowSlot`, `order-1`). Uncommitted changes + quick commit are unified into `features/commit/Commit.tsx::CommitWidget` (inline `CommitForm` popover + `"Inspect diff"` link, also used on the timeline). The chat's node is `MoveControls.tsx::NodePicker` in the
  message bar (`Composer`), name hidden below `@container/run` 20rem.
* **Screen and browser are seen whole** (`DesktopPanel.tsx`, `BrowserPanel.tsx`, `fit.ts`): always in proportion ("Fit, 64%", never upscaled
  for the browser; noVNC's `scaleViewport` for the screen, in a box placed with `absolute inset-0`) or at their own size with scrolling
  (`useZoom`, kept per kind). The pane's left edge resizes (drag, arrows; width in localStorage, the chat keeps ≥ 360px).
* **Needs you** (`Layout.tsx::NeedsYou`, `useWaitingChats`): "■ N" in the top bar, a list across every project; `N` opens the next waiting
  chat. It rolls up in the sidebar: chat → folded branch → the project switcher (another project).
* **Palette** (`components/Palette.tsx::PaletteButton`, `openPalette`; ranking `lib/palette.ts`, tested; recents `store/recent.ts`,
  localStorage `turnout.recent`): Ctrl/Cmd+K (not inside `.xterm`). Recent first, then chats of every project (settled too), projects and
  their places, the project's branches and "branch › place", the branch's files, settings entries, actions. A Popover from the top bar; on
  phones a full-screen sheet (`Popover fill`).
* **Back and forward** (`lib/history.ts`): every history entry is stamped with its place (`history.state.turnout`), so the top bar knows
  whether there is a step back or forward (no Navigation API in WebKit). Replacing an address goes through `replaceHash` / `replaceRoute`
  (never `location.replace` or a bare `history.replaceState`, which lose the stamp). Alt+←/→, Cmd+[ / ], mouse buttons 3/4 (`historyKeys`,
  started in `main.tsx`); the phone bar shows Back in place of the logo once there is a step. Settings and Nodes also show a labelled way
  back ("← webshop › feat/x › Code", `ReturnLink`, the last address inside a project: `store/remembered.ts::lastInside`).
* Tests: `pick(label, option)` from `test/fixtures.ts`; pages with the code workbench call `resetWorkspaces()`; `clearSettled()`, `resetRemembered()` and `resetRecent()` run in teardown.

### Shell (`components/Layout.tsx`)
The hierarchy is project › branch › place, one navigator per level. **Sidebar = the one tree** (`lib/sidebar.ts::projectTree`, tested):
mark, the project switcher (other projects that need you carry the amber mark there; "All projects" at the end of its menu), Timeline,
Artifacts, Dashboards, New chat (`C`), then **Branches**: the Hub's branches and every branch with a chat of its own, newest work first, each a row that
goes to where you were on it (`enterBranch`) with a fold (unfolded when it is the page's, holds the page's chat, or has live chats; the user's choice kept in
`turnout.sidebar.folds.<project>`); under it its chats (marks centred on a title of up to two lines; state and age on hover; settle on hover),
"N settled" at the end (exactly its own settled chats, with their subagents); a folded branch shows needs you / working. **A subagent is listed
under the chat that started it, wherever its branch is**, while it works and after; finished one-shots go (`shownBelow`, as on the timeline). So a
branch only subagents work on (one `spawn` made) has no row: only as the default branch or while Code/Terminal/App is on it. Its needs you / working
roll up to the parent's branch. Archived branches, and a branch the graph has no lane for (unless an agent works there), are in a collapsed
"Archived (N)", also while the page is on one (it opens then). Nodes and Settings at the bottom. Outside a project it keeps the last one. Settled is client-only (`store/settled.ts`).
**Top bar**: back/forward, the breadcrumb (`project › branch ▾ › place › [parent ›] chat`, `Breadcrumbs`), the page's facts and actions,
needs-you count, palette. **Place row** under it (desk). **Phone**: top bar = Back, the branch switcher (else the page's name), page
actions, needs-you, palette; a row under it with the chat's title and facts and the pane toggles; bottom bar Tree (this sidebar as a sheet)
· Chat · Code · Terminal · App (for the page's branch, else the last one, else the default).

Routes (`lib/router.ts`, hash): `#/projects`, `#/projects/:id[?branch=]` (timeline), `…/new[?branch=&attach=&step=]`, `…/code?branch=&view=&version=&path=&commit=`,
`…/terminal?branch=&node=`, `…/app[?branch=]`, `…/artifacts[?path=]`, `…/dashboards[?name=]`, `…/codegraph[?branch=]`, `#/blocks/:id[/screen|/browser][?side=screen|browser&artifact=&attach=]`, `#/nodes`,
`#/usage` (`features/usage/UsageView.tsx`, next to user in `Layout.tsx::SidebarAccount`), `#/oauth/authorize` (`features/auth/OAuthAuthorize.tsx`), `#/settings/…`. The Terminal place's view is `features/terminal/TerminalView.tsx`.

### Timeline (project page)
* A timeline you scroll through time. Pure, tested logic in `lib/graph/`: `branches.ts`, `model.ts` (events, forks, rows, tracks),
  `scale.ts` (log time), `layout.ts` (pixels, `hitTest`), `peek.ts`, `overview.ts`, `ruler.ts`, `commits.ts`.
* **Forks** (DESIGN.md's Fan-out Rule; tests `lib/graph/forks.test.ts`): `ModelLane.base` = the parent's commit a branch was made from (parent
  of its oldest own commit, else its tip, when on a drawn line and older than the branch), `bundle` = branches from that commit. The branch's
  line starts at that commit's time and `LaneLayout.fork` leaves at that commit's place on its mark (`placeCommits` → `commitX`); `bundleRadii` /
  `bendR` / `forkRoom` (model.ts) are the only bend sizes, shared by the walk and the layout, and every curve between rails is an `elbow`
  (layout.ts). The walk keeps a fork after the parent's finished sheets like a next chat, and the parent's later chats after the bundle's bends:
  sheets are never cut to below a next chat's room. Tracks follow the branch tree, newest child nearest (`assignTracks`); `previous` rows are
  kept unless that makes forks cross more rails than the tree's order; `trackKey` includes the base so rows are found again once commits load.
* **Layout depends on data + zoom only, never on pointer or scroll**; hovering may change ink only. **No dashed or dotted lines.**
* Drawing in `features/graph/`: `BranchGraph`, `useTimeline` (scroll, zoom), `Rails` (one SVG; pass plain values to `Rail`, never the
  layout), `ChatSheet`, `BranchLabel`, `TimelineBar`, `CommitMarks` (+ `CommitCiMark` & CI check popovers, pure `lib/ci.ts`).
* **Read-out** (`Peek.tsx`) is the one way the canvas explains a thing, never a `title`; elements opt in with `data-peek`.
* Everything a branch can do is in `branchActions.tsx::useBranchActions`, shared with `BranchPanel.tsx`: add branch actions there.
* Merge dialog `BringTogether.tsx`, Reconcile options `Reconcile.tsx`, clean-up `CleanUpDialog.tsx` (+ `cleanup.ts`), go back
  `GoBackDialog.tsx`. Merged branches are ordinary lines with a curve; archived ones have no line.
* **Settled** (`store/settled.ts`, shared with the sidebar): a settled chat is a hollow mark (`SettledChat`, `compact`). Settle = the settle mark on a sheet's hover, `S` on the chat the arrow keys are at, or right-click / long-press on any chat for a text menu (Open chat, Settle chat, Bring back; `ChatMenu` in `BranchGraph.tsx`, works at any width and zoom); live chats and subagents refuse. Unsettle = the button beside the mark, `S` again or the menu. The toolbar eye hides them.
* Spent one-shot subagents are not drawn; one-shots on the parent's branch fold into its sheet (`lib/family.ts`).

### Message bars and chat
* Two bars, one family: `blocks/Composer.tsx` (chat: Send, Stop, Retry, why it waits) and `graph/ChatComposer.tsx` (every new chat,
  inline or on `NewChatView.tsx`, `#/projects/:id/new`, shortcut `C`). Row: attach + Step + `CapabilitiesButton` (`blocks/Capabilities.tsx`, extensible per-chat browser/screen/CUA popover inheriting project defaults) left; `RunSettings.tsx`, mic, Send right.
  Nothing appears or disappears in the row as you work; effort is always its own picker before the agent button
  (`RunSettings`: always an explicit level like "High", never "Default", at every width and on phones; only an agent without effort steps has none), never nested in the agent button. A chosen step is one line above the text (`StepLine.tsx`); the text stays the user's words.
* `PromptArea` sizes itself (`useAutoGrow`): **never a `flex-1`/`min-h-0` item**.
* **The chat's column** (`.chat` + `.chat-col`, `--chat-w`/`--chat-measure` in `index.css`; DESIGN.md's Chat Column Rule): track, `Composer`, `ChatFamily`,
  `Plan`, `Pins` share it, each inside a `.chat` container (cqw); prose is capped at 70ch, wide things use the column. Never a fixed `max-w-[…rem]` there.
* **Scrolling the conversation** (`blocks/useFollow.ts`, rules pure in `lib/follow.ts`): one ResizeObserver follows the end before paint or keeps an
  anchor in place (the scroller has `overflow-anchor: none`); any move up stops following. Never write `scrollTop` per chunk or render, never smooth.
* Chat track (`blocks/EventStream.tsx`, `.track`): no bubbles or cards; crisp minimal glyphs on the track (`IconUser`/`TurnoutMark`/`IconClock`/`IconAttention`/`IconCheckCircle`/`IconXCircle`/`IconMilestone`). Agent text via `Markdown.tsx` (GFM, no raw HTML). Images/screenshots in `Media.tsx` and `Wrote.tsx` start collapsed behind an expandable toggle. `RunSettings.tsx` / `protocol/src/models.rs` never expose a `"Default"` model option. Tool calls are
  one closed line each (`ToolCall.tsx`, pure `lib/tools.ts`). `lib/timeline.ts::buildTimeline` reuses unchanged items.
  `MessageActions.tsx` is the only place for message actions. Drafts in `drafts.ts`.
* Chats come from `store/chats.ts` (`useProjectChats`, `useFamily`, `useChat`). Subagent UI: `ChatFamily.tsx`, `AgentMessage.tsx`, pure `lib/family.ts`.
* Other chat parts: `Plan.tsx`, `Question.tsx`, `CredentialRequest.tsx`, `Media.tsx`, `ChatPorts.tsx`, `BrowserPanel.tsx`, `DesktopPanel.tsx`, `SidePane.tsx`, `CheckRun.tsx`,
  `Subagent.tsx`, `StepResult.tsx`, `SendNow.tsx`, `features/tasks/`.

### Other pages
* **Code** (`features/code/`, `#/projects/:id/code?branch=&commit=&path=`): `Workbench.tsx`; `workspace.ts` owns tabs, drafts and the edit
  session (all writes via `Workspace.edit`/`run`). `editor/` is CodeMirror and **must only be imported lazily**. Every diff goes through
  `editor/lineDiff.ts::byLines`. `VirtualRows` never draws every row per scroll event. Syntax colours: `highlight.ts` (one `Lang` + `BY_EXT` per language). Language servers: §5.17.
  File icons: `FileIcon.tsx` + `iconTheme.ts` (Material Icon Theme, `fileIcons.ts` Vite plugin); completion icons: `lsp/codicons.ts`; colours
  `--symbol-*` in `index.css` (DESIGN.md, The Code Page Exception).
  **Markdown preview** (`MarkdownPreview.tsx`, pure + tested `markdown.ts`): `.md`/`.markdown`/`.mdx` files in `FilePane.tsx` (`MarkdownOr`) get Source | Preview | Side by side (wide only)
  around the lazy editor; the editor is mounted only while the source shows. A file opens in the last choice (localStorage `turnout.code.view.<project>`, per path), else Preview when
  read-only (origin, locked branch) and Source when editable. Mod+Alt+V toggles (Ctrl+Shift+V is the browser's plain paste, Ctrl+Shift+M the lint panel). The renderer is the chat's `blocks/Markdown.tsx`
  with `components` for `a`/`img`: links resolve against the file's folder (`resolveLink`: repo files open in the workbench in the same version, `#anchors` scroll to GitHub-style heading ids, http(s)/mailto open in a
  new tab, files not in the local tree and anything leaving the repo are plain text). Repo images come through `api.codeFile` (text only: SVG shows as a data URL in `<img>`, other pictures show their alt text; the
  Hub sends no bytes); pictures from other sites are never loaded. YAML front matter is shown as a code block. Document type scale is `.prose-doc` in `index.css`.
* **Terminal** (§5.20; `features/terminal/TerminalPane.tsx` = PTY socket + reconnect; `terminal/open.ts` = the xterm; pure `lib/terminal.ts`: palette,
  font stack, options, keys): feels like Ghostty/Konsole. WebGL renderer (lazy `@xterm/addon-webgl`, DOM on failure or context loss) with
  `customGlyphs` so powerline and box drawing are exact; Unicode 15 graphemes; block cursor (outline when unfocused); padding on `.xterm`
  (`terminal.css`, so FitAddon counts it), never on its parent. Fonts: the user's one-cell `… Nerd Font Mono` first, then bundled JetBrains
  Mono and `Symbols Nerd Font Mono` (`terminal/SymbolsNerdFontMono.woff2`, MIT, whole private-use ranges; waited for before the first
  measure). Ctrl+Shift+C/V, Ctrl/Shift+Insert, right click = copy else paste, links open on Ctrl/Cmd+click (tap on touch). Never `lineHeight` ≠ 1
  or `allowTransparency` (blur, powerline gaps). The palette is tested for contrast on the page (`terminal.test.ts`).
* **Artifacts** (`features/artifacts/`): one viewer per `ArtifactKind`; whiteboard is Excalidraw, loaded lazily, fonts self-hosted.
* **Nodes** (`features/nodes/`, pure `nodeTree.ts::mapNodes`): Topology overview bar (computers, providers, project sandboxes, global Sandbox Hub URL link), **Sandbox providers** (Incus, connected Docker/Podman with visible configuration strips and tree-indented project sandboxes) and **Computers** (standalone nodes with tree-indented built-in Docker/Podman containers & microVMs and Tart macOS VMs, configurable via `BackendDialog.tsx`). `NodeSelector.tsx` separates Standalone nodes vs Sandboxes in chat/move pickers: clicking a sandbox provider auto-resolves/auto-provisions the project's VM, while an inconspicuous nested chevron expands only that project's VMs + "+ New VM". Drain/start/stop/remove/destroy sit in each row's ⋯ menu. `BackendDialog.tsx` + pure `backendForm.ts` (secrets write-only; never save `•••`).
* **Settings** (`#/settings/<agents|credentials|voice|local|hub>`, `features/settings/`): `SettingsView.tsx` = a sticky bar (section tabs with a 2px
  underline, and the search over all sections) over the section; a result opens its section and scrolls to `data-setting="<id>"`, tinted (`.found`).
  **A new setting needs an entry in `searchIndex.ts` and a `data-setting` on its row or section** (`parts.tsx`: `Group id`, `Setting`; a test
  checks the Hub, Voice and Credentials anchors). Sections look alike through `parts.tsx` (`Group`, `SectionHead`, `InfoRow`); forms with a Save
  button pin it to the bottom while there are unsaved changes. Agents setup + compare (`agents/`, pure `mcp.ts`, `compare.ts`), This computer
  (`LocalSettings.tsx`, desktop only), Hub (`HubSettings.tsx`: limits, sync mode, agent and model for git work, Git hosts, SSH key).
* **Voice** (`features/voice/`): `MicButton` is the whole hook-in for a bar. Engines (`select.ts`): Hub cloud → local Whisper → Web Speech.
  Live dictation: `segmenter.ts` → `live.ts` → `hallucination.ts`; all pure and tested on synthetic PCM. Whisper runs in a worker; its
  WASM is served by us at `/voice/ort/`, never a CDN, and the service worker must never delete Cache Storage `transformers-cache`.

## 7. Conventions

* **SQLite**: the Hub prefers `sqlx::query!`/`query_as!` (compile-time checked against `.dev/hub/hub.db`: `just db` first; no `.sqlx/` cache), runtime
  `sqlx::query` where a query is built dynamically; the daemon uses runtime queries (other schema). New tables → a new numbered migration; never edit an applied one. PRAGMAs
  in connect options.
* **Errors**: `anyhow` in binaries/glue, `thiserror` in libraries; the API returns `ApiErr` → `ApiError` JSON. **Logging**: `tracing`.
* **Git** is always the system `git` via `tokio::process::Command`.
* **Secrets** are never logged; stored sealed with ChaCha20-Poly1305 under `TURNOUT_SECRET_KEY`.
* **Tests**: unit tests next to the code; Hub DB tests use `db::test_pool()`; API/scheduler tests in `hub-tests/tests/hub/core_tests.rs`
  (`harness()` + `MockDispatch`), real Hub + nodes in the other modules there. Tests that `git commit` pass
  `-c commit.gpgsign=false -c tag.gpgsign=false`.
* **Commits** are signed through an SSH agent; when `ssh-add -l` fails, commit with `git -c commit.gpgsign=false commit`. Never change the git config.

## 8. Configuration

**Every option, default and path: [`docs/CONFIG.md`](docs/CONFIG.md).** Strict precedence everywhere, later wins: **built-in default < config file (`hub.toml` / `node.toml` / UI edits) < environment (`TURNOUT_*`, `.env`) < CLI flag (`--*`)**.
Option `x` = file key `x` = `TURNOUT_X` = `--x` (`-` for `_`), one flat namespace for Hub, node, desktop and CLI (`turnout_protocol::layered`). Set `allow_ui_config_edit = false` (`TURNOUT_ALLOW_UI_CONFIG_EDIT=off`) on Hub or Node to disable UI edits.

* **Where options are read**: Hub `hub/src/config.rs` (`HubConfig::load`), node `daemon/src/config.rs` (`DaemonConfig`, flags of `run`;
  `EXTRA` options without a flag via `config::var`), desktop `desktop/src/prefs.rs`, CLI `cli/src/args.rs`. Nowhere else reads `TURNOUT_*`
  for configuration. A config file's values become clap defaults (`layered::apply_file`); unknown keys are an error.
* **A new option**: a field (or `EXTRA` name) whose env is `TURNOUT_<FIELD>` (`names_follow_the_rule` tests check it), a row in
  `docs/CONFIG.md` and `site/src/pages/docs/configuration.astro`, a line in `.env.example`, and a Nix option where worth setting at install (§4 Packaging).
* `.env` at the repo root (gitignored, `chmod 600`; quote values with spaces, or dotenvy silently drops that line and the rest): template
  `.env.example`, regenerate with `rm .env && just env`. Dev: Hub data in `.dev/hub`, node `TURNOUT_HOME=.dev/daemon`. `DATABASE_URL` is
  only sqlx's compile-time database (the `justfile` sets it); the Hub reads `TURNOUT_DATABASE_URL`.

| Variable | Purpose |
|---|---|
| `TURNOUT_COMMIT` | build time: the commit `turnout_daemon::BUILD` names where there is no `.git` (Nix) |
| *set by Turnout*: `TURNOUT_PORT_RANGE_START`, `TURNOUT_PORT_RANGE_END`, `TURNOUT_CHAT_ID`, `TURNOUT_PROFILE_DIR`, `TURNOUT_ARTIFACTS`, `TURNOUT_DASHBOARDS`, `TURNOUT_DASHBOARDS_TOKEN`, `TURNOUT_CREDENTIALS`, `TURNOUT_NET_HELPER`, `TURNOUT_DESKTOP_OF` | per chat / internal, never configured |
