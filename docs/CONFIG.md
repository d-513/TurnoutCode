# Configuration

## Precedence

Strict hierarchy everywhere — later wins:

**built-in default < config file (TOML / UI edits) < environment variable (`TURNOUT_*`) < command-line flag (`--*`)**

* **One name everywhere**: option `x` is `x` in TOML (`hub.toml` / `node.toml`), `TURNOUT_X` in the environment (and `.env`, loaded from the current directory or a parent unless `TURNOUT_NO_DOTENV=1`), and `--x` (with `-` for `_`) as a CLI flag.
* **Environment variables strictly supersede TOML and UI edits**: any option set via `TURNOUT_*` (or a CLI flag) is pinned and shown as read-only in the UI.
* **Hub (`turnout-hub`)**: `default < hub.toml < hub_settings (DB, Settings → Hub) < TURNOUT_* env < CLI flag`. Every global Hub setting supports env vars and `hub.toml`. Set `allow_ui_config_edit = false` (`TURNOUT_ALLOW_UI_CONFIG_EDIT=off`) to disable UI edits completely.
* **Node (`turnoutd`)**: **one** config file (`node.toml`). `default < node.toml < TURNOUT_* env < CLI flag`. `turnoutd join`, `turnoutd leave --forget`, local `Settings → This computer`, and remote `Nodes → Configure node.toml…` (over Hub→Daemon RPC) all read and write `node.toml`. Set `allow_ui_config_edit = false` (`TURNOUT_ALLOW_UI_CONFIG_EDIT=off`) or mount `node.toml` read-only to disable UI edits.
* **Desktop (`turnout-desktop`)**: `desktop.json` sits below `TURNOUT_DESKTOP_NODE`.
* **Project-level settings**: stored in the Hub database per project (plus optional `.turnout.toml` in each Git repo).
* **Validation**: unknown keys in `hub.toml` or `node.toml` are rejected at startup and on UI save. Relative node paths resolve against `.env`'s directory (else cwd).
* **Boolean switches**: accept `1` / `true` / `yes` / `on` and `0` / `false` / `no` / `off` (case-insensitive).
* **Child processes**: agents, terminals, and app runs never inherit host `TURNOUT_*` config variables (only explicit per-chat runtime vars like `PORT`, `TURNOUT_PORT_OFFSET`, `TURNOUT_CREDENTIALS`, `TURNOUT_ARTIFACTS`, `TURNOUT_DASHBOARDS`).

## Default paths

| What | Default path | Override |
|---|---|---|
| Hub config file | `$XDG_CONFIG_HOME/turnout/hub.toml` (optional) | `hub_config` |
| Hub data (`hub.db`, `repos/`, `vault/`, `dashboards/`, `codegraph/`, `hub.key`, `hub.endpoint`, `hub.addrs`) | `$XDG_DATA_HOME/turnout/hub` (`/var/lib/turnout` in services) | `hub_data_dir` |
| Node config dir (`node.toml`, `desktop.json`) | `$XDG_CONFIG_HOME/turnout` | `home`, `node_config` (file only) |
| Node state (`node.key`, `local_cache.db`, `blobs/`, `profiles/`, `browser/`, `nixenv/`, `apps/`, `daemon.lock`) | `$XDG_STATE_HOME/turnout` | `home` |
| Node socket (`daemon.sock`), desktop lock | `$XDG_RUNTIME_DIR/turnout`, else state dir | `runtime_dir`, `home` |

XDG defaults: `~/.config`, `~/.local/share`, `~/.local/state`. Container Hub reads `/etc/turnout/hub.toml` (optional) and stores data in `/var/lib/turnout`. A config file explicitly named by `hub_config` / `node_config` must exist.

## Hub (`turnout-hub`)

All options accept `hub.toml`, `TURNOUT_<NAME>`, and `--<flag>` unless noted (`—` = env/flag only). Options marked **UI** are also editable in **Settings → Hub** (below env/CLI, unless `allow_ui_config_edit = false`).

### Core & networking

| Option | Default | UI | Meaning |
|---|---|---|---|
| `hub_config` | see paths | — | config file path (env/flag only) |
| `hub_http_addr` | `127.0.0.1:7878` | | HTTP/WS listen address (API, web UI, previews) |
| `hub_data_dir` | see paths | | data directory |
| `database_url` | `sqlite:<hub_data_dir>/hub.db` | | SQLite connection URL |
| `web_dist` | none | | built web UI directory served at `/` |
| `cors_origins` | none | | extra browser origins allowed (TOML array / env comma-separated); desktop origins always allowed |
| `hub_iroh_port` | `0` (random) | | UDP port nodes dial (IPv4 + IPv6) |
| `hub_iroh_advertise_addrs` | none | | extra `IP:port` UDP addresses advertised in `/health` (for NATted containers) |
| `guest_daemon_dir` | `turnoutd` beside Hub | | per-arch `turnoutd` binaries for sandboxes (`<dir>/<arch>/turnoutd` or `<dir>/turnoutd-<arch>`) |
| `allow_ui_config_edit` | `on` | | allow editing global Hub settings from the UI (`off` = read-only in UI) |

### Global behavior (editable in Settings → Hub unless env-pinned)

| Option | Default | UI | Meaning |
|---|---|---|---|
| `preview_domain` | `localhost` | yes | previews at `<port>-<branch>.<project>.<domain>` (require Hub auth) |
| `origin_poll_secs` | `45` | yes | interval in seconds for polling origins, PRs, and CI (≥ 10) |
| `default_branch` | `main` | yes | fallback default branch for new projects |
| `sync_mode` | `automatic` | yes | `automatic` or `manual` node-to-Hub folder sync |
| `agent_max_depth` | `3` | yes | max subagent nesting depth (user chat = 0; `1..=10000`) |
| `agent_max_running_per_chat` | `10` | yes | max concurrent running subagents per parent chat (`1..=10000`) |
| `agent_max_per_family` | `40` | yes | max total non-stopped chats in one family (`1..=10000`) |
| `agent_max_agent_turns` | `200` | yes | max agent-initiated turns before pausing for Continue (`1..=10000`) |
| `helper_agent_harness` | none (auto) | yes | harness for commit messages & chat titles (`claude_code`, `codex`, `antigravity`, `opencode`, `kimi`, `copilot`, `grok`, `qwen`) |
| `helper_agent_model` | none (quickest) | yes | model ID for helper agent (applies when `helper_agent_harness` is set) |
| `helper_agent_effort` | none (lowest) | yes | effort level for helper agent (`low`, `medium`, `high`, `xhigh`, `max`) |
| `hub_guest_url` | `http://<hub_http_addr>` unless loopback | yes | HTTP(S) address sandboxes use to reach the Hub |
| `sandbox_git_name` | none | yes | Git `user.name` configured inside newly provisioned sandboxes |
| `sandbox_git_email` | none | yes | Git `user.email` configured inside newly provisioned sandboxes |
| `sandbox_idle_stop_mins` | `0` (disabled) | yes | auto-stop idle sandboxes after N minutes (`0..=10080`) |

### Authentication, secrets & OIDC

| Option | Default | Meaning |
|---|---|---|
| `admin_user` | `admin` | bootstrap administrator username |
| `admin_password` | none | bootstrap administrator password (hashed with Argon2id in DB) |
| `api_token` | none | static bearer token authenticating as the bootstrap admin (CLI, scripts, auto-enroll) |
| `secret_key` | required | 32-byte hex key sealing every stored secret |
| `github_token` | none | fallback github.com token for admin users (Settings → Hub → Git hosts stores per-user tokens encrypted) |
| `oidc_issuer` | none | OIDC issuer URL (enables Authorization Code + PKCE S256 login) |
| `oidc_client_id` | none | OIDC client ID (required when `oidc_issuer` is set) |
| `oidc_client_secret` | none | OIDC client secret (optional for public PKCE clients) |
| `oidc_redirect_url` | derived | explicit OIDC callback URL (defaults to `<proto>://<host>/api/v1/auth/oidc/callback`) |
| `oidc_scopes` | `openid profile email` | space-separated OIDC scopes requested |
| `oidc_provider_name` | `SSO` | sign-in button label |
| `oidc_auto_provision` | `on` | auto-create Turnout users on first OIDC sign-in (`off` = pre-existing/linked only) |
| `oidc_admin_emails` | none | verified emails promoted to `admin` (TOML array / env comma-separated) |
| `oidc_admin_groups` | none | OIDC `groups` claim values promoted to `admin` |
| `oidc_allowed_emails` | none | optional allowlist of verified emails |
| `oidc_allowed_domains` | none | optional allowlist of verified email domains |
| `oidc_allowed_groups` | none | optional allowlist of OIDC groups |
| `disable_password_login` | `off` | disable password login (Hub refuses to start if `on` without OIDC) |

## Node daemon (`turnoutd`, and desktop app's embedded node)

Flags belong to `turnoutd run`. Options marked *no flag* are read from `TURNOUT_<NAME>` or `node.toml` where used. **All** options except `home` and `node_config` can be set in `node.toml` and edited from the UI (local **Settings → This computer** or remote **Nodes → Configure node.toml…**), unless pinned by env/CLI or locked via `allow_ui_config_edit = false`.

### Core, identity & UI editing

| Option | Default | Notes | Meaning |
|---|---|---|---|
| `home` | none (XDG) | env/flag only | single directory for config, state, and socket |
| `node_config` | `<config dir>/node.toml` | env/flag only | explicit `node.toml` path (must exist) |
| `runtime_dir` | see paths | | directory of `daemon.sock` |
| `hub_url` | none | live form + TOML | Hub HTTP(S) address (discovers iroh ID via `/health`; auto-enroll) |
| `hub_endpoint_id` | from `hub_url` | | explicit Hub iroh EndpointId |
| `hub_endpoint_file` | none | | file holding Hub iroh EndpointId (`hub.addrs` beside it) |
| `hub_ca_cert` | none | no flag | extra PEM CA bundle trusted when dialing `hub_url` over HTTPS |
| `join_token` | none | | one-time join token (first connection only; never persisted) |
| `api_token` | none | | Hub API token for auto-enroll (never persisted) |
| `node_name` | hostname | live form + TOML | display name shown on Nodes page |
| `isolation_tier` | `host` | | `host` or `sandboxed` (inside sandboxes) |
| `run_chats` | `on` | live form + TOML | run chats/agents/terminals on this node |
| `host_sandboxes` | `on` | live form + TOML | run built-in sandboxes here (always off inside sandboxes) |
| `code_root` | `~/code` | live form + TOML (live) | project anchor checkouts `<code_root>/<repo>` |
| `worktree_root` | `<code_root>/<repo>-turnout` | live form + TOML (live) | branch worktrees `<root>/<repo>/<branch>` |
| `browser_path` | auto on `PATH` | live form + TOML (live) | Chrome/Chromium/chrome-headless-shell executable for `browser_*` tools |
| `isolate_network` | `off` | live form + TOML (live) | Linux: per-chat network namespace (`bwrap`, `pasta`, `nsenter`) |
| `cas_debounce_ms` | `2000` | live form + TOML | debounce in ms for file-watcher CAS snapshots (`50..=600000`) |
| `pty_ring_bytes` | `65536` | | terminal scrollback buffer replayed on re-attach |
| `heartbeat_secs` | `15` | | control-channel heartbeat interval |
| `reconnect_max_secs` | `60` | | max reconnect backoff |
| `allow_ui_config_edit` | `on` | live | allow editing `node.toml` from local/remote UI (`off` = read-only in UI) |

### Agents, LSPs & virtual screens (no CLI flag — env or `node.toml`)

| Option | Default | Meaning |
|---|---|---|
| `harness_cmd_<kind>` | built-in | override an agent's ACP command (`harness_cmd_claude_code`, `harness_cmd_codex`, …) |
| `lsp_cmd_<kind>` | built-in table | override a language server command (`lsp_cmd_rust`, `lsp_cmd_typescript`, …) |
| `lsp_path` | none (Nix sets it) | colon-separated folders of shipped language servers, searched after repo Nix env and `PATH` |
| `lsp_idle_secs` | `600` | stop an idle language server after N seconds with no viewers |
| `desktop` | `on` | `off` disables isolated virtual screens (`desktop_*` tools) on this node |
| `desktop_tools` | none (Nix sets it) | Linux: folder with `sway`, `wayvnc`, `dbus-daemon`, `Xwayland`, `at-spi2-registryd` (searched before `PATH`) |

### Built-in sandboxes (no CLI flag — env or `node.toml`)

| Option | Default | Meaning |
|---|---|---|
| `oci_runtime` | `podman`, else `docker` | `podman`, `docker`, an executable path, or `off` |
| `oci_image` | `localhost/turnout-sandbox:latest` | container sandbox base image (Fedora bootc) |
| `oci_cpus` / `oci_mem_mib` | `2` / `4096` | container CPU and memory (MiB) limits |
| `oci_network` | per-container default | runtime network name (`host` is refused) |
| `fc_kernel`, `fc_rootfs` | none | Firecracker guest kernel (`vmlinux`) and template ext4 rootfs (both required) |
| `fc_bin`, `fc_jailer` | `firecracker`, `jailer` on `PATH` | Firecracker executables |
| `fc_use_jailer` | `off` | launch Firecracker VMs through Jailer (requires root) |
| `fc_uid`, `fc_gid` | `10000` | Jailer UID / GID |
| `fc_chroot_base` | `/var/lib/turnout/jailer` | Jailer chroot base directory |
| `fc_vcpus`, `fc_mem_mib` | `2` / `2048` | Firecracker VM size |
| `tart_bin` | `tart` on `PATH` | Apple Silicon macOS Tart CLI binary |
| `tart_image` | `ghcr.io/cirruslabs/macos-sequoia-base:latest` | default base Tart VM image (also overridable in Nodes UI) |
| `tart_cpus`, `tart_mem_mib` | `4` / `4096` | default Tart VM size (also overridable in Nodes UI) |
| `tart_ssh_user`, `tart_ssh_password`, `tart_ssh_key` | `admin`, `admin`, none | SSH credentials for bootstrapping Tart guests (key disables password askpass) |

`turnoutd join <hub_url> [--join-token T | --api-token T] [--node-name N] [--run-chats off] [--host-sandboxes off] [--no-service]` writes `hub_url`, `node_name`, and roles into `node.toml`.

## Desktop app (`turnout-desktop`)

Reads all Node options above for its embedded/attached node, plus:

| Option | Default | Layer | Meaning |
|---|---|---|---|
| `desktop_node` | `auto` | env (`TURNOUT_DESKTOP_NODE`) > `desktop.json` > default | `auto` (attach running `turnoutd`, else embed), `external` (service only), `off` (viewer only) |
| `desktop_url` | none | env only (`TURNOUT_DESKTOP_URL`) | load UI from a dev server (Vite) instead of the bundled web UI |
| `no_shell_path` | `off` | env only (`TURNOUT_NO_SHELL_PATH`) | macOS: skip login-shell `PATH` hydration on GUI launch |

App-only UI preferences (`desktop.json`): `close_to_tray` (`true`), `start_hidden` (`false`). Flags: `--hidden`, `--autostart`.

## CLI (`turnout`)

Environment variables and CLI flags only:

| Option | Default | Meaning |
|---|---|---|
| `hub_url` | `http://127.0.0.1:7878` | Hub HTTP(S) base URL |
| `api_token` | none | bearer token |

## Process environment switches

Env-only switches accepted by the binaries (`1`/`true`/`yes`/`on` vs `0`/`false`/`no`/`off`):

| Variable | Binaries | Default | Meaning |
|---|---|---|---|
| `TURNOUT_NO_DOTENV` | all | `off` | skip loading `.env` (set automatically by NixOS services and container image) |
| `TURNOUT_ALLOW_INSECURE_KEY` | `turnout-hub` | `off` | allow the all-zero `TURNOUT_SECRET_KEY` placeholder in throwaway dev |
| `RUST_LOG` | `turnout-hub`, `turnoutd`, `turnout-desktop` | `info` | `tracing_subscriber` log filter |
