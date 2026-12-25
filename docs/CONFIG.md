# Configuration

## Precedence

Later wins: **built-in default < config file < environment variable < command-line flag < saved in the app**.

* Option `x` is `x` in a config file (TOML), `TURNOUT_X` in the environment (also `.env`, loaded from the current folder or a
  parent), `--x` with `-` for `_` as a flag. One name per option across all components; a shared name means the same thing.
* Saved in the app: Hub `hub_settings` (Settings → Hub), node `settings.json` (Settings → This computer, `turnoutd join`), desktop
  `desktop.json`. Only the options marked *app* below; clearing one there falls back to the layers below it.
* Unknown keys in a config file are an error. `—` = no such layer. Relative node paths resolve against the `.env`'s folder.
* Agents, terminals and other child processes never see `TURNOUT_*`.

## Default paths

| What | Path | Moved by |
|---|---|---|
| Hub config file | `$XDG_CONFIG_HOME/turnout/hub.toml` (may be missing) | `hub_config` |
| Hub data (`hub.db`, `repos/`, `vault/`, `dashboards/`, `codegraph/`, `hub.key`, `hub.endpoint`, `hub.addrs`) | `$XDG_DATA_HOME/turnout/hub` | `hub_data_dir` |
| Node config dir (`node.toml`, `settings.json`, `desktop.json`) | `$XDG_CONFIG_HOME/turnout` | `home`, `node_config` (file only) |
| Node state (`node.key`, `local_cache.db`, `blobs/`, `profiles/`, `browser/`, `nixenv/`, `apps/`, `daemon.lock`) | `$XDG_STATE_HOME/turnout` | `home` |
| Node socket (`daemon.sock`), desktop lock | `$XDG_RUNTIME_DIR/turnout`, else the state dir | `runtime_dir`, `home` |

XDG defaults: `~/.config`, `~/.local/share`, `~/.local/state`. Services: Hub `/var/lib/turnout` (NixOS module, container); the
container reads `/etc/turnout/hub.toml`. A config file named by `hub_config` / `node_config` must exist.

## Hub (`turnout-hub`)

| Option | Default | App | Meaning |
|---|---|---|---|
| `hub_config` | see paths | — | config file (env/flag only) |
| `hub_http_addr` | `127.0.0.1:7878` | | HTTP/WS listen address (API, web UI, previews) |
| `hub_data_dir` | see paths | | data folder |
| `hub_iroh_port` | `0` (random) | | UDP port nodes dial (v4 + v6) |
| `hub_iroh_advertise_addrs` | none | | extra `IP:port` UDP addresses advertised in `/health` (for NATted containers) |
| `hub_guest_url` | `http://<hub_http_addr>` unless loopback | yes | address sandboxes reach the Hub at |
| `database_url` | `sqlite:<hub_data_dir>/hub.db` | | SQLite URL |
| `admin_user` | `admin` | | bootstrap administrator username |
| `admin_password` | none | | bootstrap administrator password (hashed with Argon2id in DB) |
| `api_token` | none | | static bearer token authenticating as the bootstrap admin (CLI, scripts, node auto-enrol) |
| `secret_key` | required | | 32-byte hex key sealing every stored secret |
| `oidc_issuer` | none | | OIDC issuer URL (enables OIDC Authorization Code + PKCE login when set) |
| `oidc_client_id` | none | | OIDC client ID (required when `oidc_issuer` is set) |
| `oidc_client_secret` | none | | OIDC client secret (optional for public PKCE clients) |
| `oidc_redirect_url` | derived | | explicit OIDC callback URL (defaults to `<proto>://<host>/api/v1/auth/oidc/callback`) |
| `oidc_scopes` | `openid profile email` | | space-separated OIDC scopes requested |
| `oidc_provider_name` | `SSO` | | button label shown on the sign-in screen |
| `oidc_auto_provision` | `on` | | automatically create new Turnout users on first OIDC sign-in (`off` requires pre-existing/linked users) |
| `oidc_admin_emails` | none | | verified emails promoted to `admin` (list; env comma-separated) |
| `oidc_admin_groups` | none | | OIDC `groups` claim values promoted to `admin` (list; env comma-separated) |
| `oidc_allowed_emails` | none | | optional allowlist of verified emails (list; env comma-separated) |
| `oidc_allowed_domains` | none | | optional allowlist of verified email domains (list; env comma-separated) |
| `oidc_allowed_groups` | none | | optional allowlist of OIDC groups (list; env comma-separated) |
| `disable_password_login` | `off` | | disable username/password login (Hub refuses to start if `on` without OIDC configured) |
| `github_token` | none | | github.com fallback token for admin users (Settings → Hub → Git hosts stores per-user tokens encrypted) |
| `origin_poll_secs` | `45` | yes | how often origins, PRs and CI are checked (≥ 10) |
| `preview_domain` | `localhost` | yes | previews at `<port>-<branch>.<project>.<domain>` (require Hub auth) |
| `cors_origins` | none | | browser origins allowed (list; env comma-separated); desktop's always allowed |
| `web_dist` | none | | built web UI served at `/` |
| `guest_daemon_dir` | `turnoutd` next to the Hub | | `turnoutd` per arch for sandboxes: `<dir>/<arch>/turnoutd` or `<dir>/turnoutd-<arch>` |

App only (`hub_settings`): `default_branch`, `sync_mode`, `agent_limits`, `helper_agent`, `sandbox_git_name`, `sandbox_git_email`, `sandbox_idle_stop_mins`.
Process env only: `TURNOUT_NO_DOTENV=1` (skip loading `.env`; set by services/container), `TURNOUT_ALLOW_INSECURE_KEY=1` (allow the all-zero `secret_key` placeholder in dev).

## Node (`turnoutd`, and the desktop app's own node)

Flags belong to `turnoutd run`. Options marked *no flag* are read where they are used.

| Option | Default | App | Meaning |
|---|---|---|---|
| `home` | none (XDG) | — | one folder for config, state and socket (env/flag only) |
| `node_config` | `<config dir>/node.toml` | — | config file (env/flag only) |
| `runtime_dir` | see paths | | folder of `daemon.sock` |
| `hub_url` | none | yes | Hub's HTTP address (finds its iroh id; auto-enrol) |
| `hub_endpoint_id` | from `hub_url` | | Hub's iroh id |
| `hub_endpoint_file` | none | | file holding the Hub's iroh id (`hub.addrs` next to it) |
| `join_token` | none | | one-time join token, first connection only |
| `api_token` | none | | Hub API token: makes a join token when needed, never stored |
| `node_name` | hostname | yes | name shown in the app |
| `isolation_tier` | `host` | | `host` or `sandboxed` (inside sandboxes) |
| `run_chats` | `on` | yes | run chats here |
| `host_sandboxes` | `on` | yes | run built-in sandboxes here (always off in sandboxes) |
| `code_root` | `~/code` | yes | project folders `<code_root>/<repo>` |
| `worktree_root` | `<code_root>/<repo>-turnout` | yes | branch worktrees `<root>/<repo>/<branch>` |
| `browser_path` | first of `chrome-headless-shell`, `chromium`, `google-chrome-stable` | yes | Chrome for `browser_*` tools |
| `isolate_network` | `off` | yes | a network per chat (Linux; bwrap, pasta, nsenter) |
| `cas_debounce_ms` | `2000` | yes | debounce of file-change snapshots |
| `pty_ring_bytes` | `65536` | | terminal scrollback replayed on re-attach |
| `heartbeat_secs` | `15` | | control-channel heartbeat |
| `reconnect_max_secs` | `60` | | max reconnect backoff |
| `harness_cmd_<kind>` | built in | | agent's ACP command (`harness_cmd_claude_code`, `…_codex`, …); no flag |
| `lsp_cmd_<kind>` | table | | language server command (`lsp_cmd_rust`, …); no flag |
| `lsp_path` | none (Nix packages set it) | | folders of shipped language servers, after `PATH`; no flag |
| `desktop` | `on` | | `off` = no screens for agents (Linux); no flag |
| `desktop_tools` | none (Nix packages set it) | | folder with sway, wayvnc, dbus-daemon, Xwayland, at-spi2-registryd, before `PATH`; no flag |
| `hub_ca_cert` | none | | extra PEM CA bundle trusted when dialing `hub_url` over HTTPS; no flag |
| `lsp_idle_secs` | `600` | | stop a language server this long after its last viewer; no flag |
| `fc_kernel`, `fc_rootfs` | none | | Firecracker guest kernel and rootfs (both required); no flag |
| `fc_bin`, `fc_jailer` | `firecracker`, `jailer` on `PATH` | | Firecracker programs; no flag |
| `fc_use_jailer` | `off` | | start VMs through the Jailer (root); no flag |
| `fc_uid`, `fc_gid` | `10000` | | Jailer ids; no flag |
| `fc_chroot_base` | `/var/lib/turnout/jailer` | | Jailer chroot base; no flag |
| `fc_vcpus`, `fc_mem_mib` | `2`, `2048` | | VM size; no flag |
| `oci_runtime` | Podman, else Docker | | `podman`, `docker`, a path, or `off`; no flag |
| `oci_image` | `docker.io/library/debian:trixie` | | container sandbox image; no flag |
| `oci_cpus`, `oci_mem_mib` | `2`, `4096` | | container limits; no flag |
| `oci_network` | its own per container | | runtime network (never `host`); no flag |
| `tart_bin` | `tart` on `PATH` | | Apple Silicon macOS Tart CLI binary; no flag |
| `tart_image` | `ghcr.io/cirruslabs/macos-sequoia-base:latest` | | default base Tart VM image (also overridable in Nodes UI); no flag |
| `tart_cpus`, `tart_mem_mib` | `4`, `4096` | | default Tart VM size (also overridable in Nodes UI); no flag |
| `tart_ssh_user`, `tart_ssh_password`, `tart_ssh_key` | `admin`, `admin`, none | | SSH credentials for bootstrapping Tart guests (key disables password askpass); no flag |

`turnoutd join <hub_url> [--join-token T | --api-token T] [--node-name N] [--run-chats off] [--host-sandboxes off] [--no-service]`
saves `hub_url`, `node_name` and the roles in `settings.json`.

## Desktop app (`turnout-desktop`)

Reads the node's options (above) for its own node, and:

| Option | Default | App | Meaning |
|---|---|---|---|
| `desktop_node` | `auto` | yes | `auto` (a running `turnoutd`, else in the app), `external` (only a separate `turnoutd`), `off` |
| `desktop_url` | none | | load the UI from here (Vite) instead of the bundled one; env only |

App only (`desktop.json`): `close_to_tray` (on), `start_hidden` (off). Flags: `--hidden`, `--autostart`.

## CLI (`turnout`)

| Option | Default | Meaning |
|---|---|---|
| `hub_url` | `http://127.0.0.1:7878` | Hub address |
| `api_token` | none | bearer token |

Environment and flags only.
