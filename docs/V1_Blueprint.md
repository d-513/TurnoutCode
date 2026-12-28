# Turnout Code — V1 Architectural Blueprint

> **Scope:** Authoritative V1 engineering specification for **Turnout Code** (`turnout` CLI / `turnoutd` daemon).  
> **Goal:** A single-user, self-hosted coding agent control plane that decouples **state** (chats, diffs, dirty files, branch graphs, PRs) from **compute** (local PC, static servers, Incus, Podman/Docker containers & krun/kata microVMs, Tart macOS VMs), with seamless switching across branches, CLI agents, machines, and devices (Desktop & Mobile).

---

## 1. Core Terminology

| Term | Definition |
| :--- | :--- |
| **Hub** | Self-hosted Rust control plane. Owns SQLite state, bare Git mirrors, BLAKE3 CAS dirty-file vault, GitHub/PR sync, DAG & branch-lease scheduler, and HTTP/WS reverse proxy. |
| **Node** | Any machine, container, or VM running `turnoutd`. Organized as a tree via `parent_node_id` (root = persistent physical/hypervisor host; child = ephemeral VM/container). |
| **Daemon (`turnoutd`)** | Single Rust binary with two composable roles (`runner` and `provider`). Always dials **outbound** to the Hub over `iroh` QUIC (zero inbound firewall ports). |
| **Workspace** | A working directory on a Node tied to `(project, branch)` — a visible sibling Git worktree on persistent hosts, or a standard `git clone` on ephemeral VMs. |
| **Harness** | External CLI coding agent (Claude Code, Codex CLI, Antigravity) driven via **ACP (Agent Client Protocol)**. |
| **Block** | The single unified primitive for all work: quick Q&A chats, coding tasks, read-only Plan Mode sessions, and Agent-Managed Merges. |

---

## 2. Tech Stack & Monorepo Structure

### Backend & Desktop (Rust Workspace)

| Layer | Crate / Tool | Role |
| :--- | :--- | :--- |
| **Daemon ↔ Hub Transport** | `iroh` | Encrypted P2P/relayed QUIC by `EndpointId`, NAT traversal, unlimited multiplexed bidirectional streams (`open_bi()`), `postcard` binary framing + raw byte streams. |
| **Hub ↔ UI API** | `axum` (HTTP/JSON + WebSocket) + `specta` | Single typed API serving Desktop (Tauri WebView), Mobile (PWA), and browsers. `specta` / `tauri-specta` auto-generates `bindings.ts` directly from Rust structs. |
| **Database** | `sqlx` (SQLite, WAL mode) | Compile-time checked queries and migrations. |
| **ACP Bridge** | `agent-client-protocol` + `agent-client-protocol-tokio` | Official Rust ACP SDK for spawning and streaming CLI harnesses. |
| **GitHub / PRs** | `octocrab` | Typed GitHub REST/GraphQL client (PRs, reviews, CI checks, ETag polling, webhooks). |
| **Git & CAS** | `tokio::process::Command` (`git`) + `notify` + `blake3` | System `git` for 100% worktree/`.gitignore` fidelity; `blake3` for dirty-file CAS. |
| **Terminals** | `portable-pty` | Cross-platform PTY with 64KB in-memory ring buffer. |
| **Compute Drivers** | Built-in: Podman/Docker CLI (OCI containers & `krun`/`kata` KVM microVMs), Tart (Apple Silicon macOS VMs), run by `turnoutd`'s executor role. Connected: Incus REST, Docker/Podman Engine API (`reqwest`), driven by the Hub. | Built-in ones never run in the Hub; connected ones never need a node role (a node may forward bytes to them). |
| **Desktop Shell** | **Tauri v2** | Wraps `apps/web` + embeds `daemon` crate via Smart Attach; IPC used only for OS-native plumbing (tray, windows, local daemon attach). |

### Frontend (`apps/web`)
*   **React 19 + TypeScript + Vite + Tailwind CSS**, consuming generated `bindings.ts`.
*   **Components:** `@xterm/xterm` (PTY), diff viewer, `noVNC` (remote Linux GUI), interactive Branch Graph DAG.
*   **Mobile:** Responsive **PWA** served directly by the Hub.

### Monorepo Layout

```text
turnout-code/
├── Cargo.toml
├── crates/
│   ├── protocol/       # Shared Rust structs (specta::Type), iroh RPC frames, CAS manifest
│   ├── cas/            # BLAKE3 blob store + `git status --porcelain -z -uall` walker
│   ├── hub/            # Control plane (axum, sqlx, iroh, bare Git, octocrab, scheduler)
│   ├── daemon/         # Unified turnoutd binary & lib (runner + provider + local_cache.db)
│   └── desktop/        # Tauri v2 desktop app (embeds daemon crate + apps/web)
├── migrations/         # sqlx SQLite migrations (Hub + Daemon local cache)
└── apps/
    └── web/            # Shared Desktop UI & Mobile PWA
```

---

## 3. Unified `turnoutd` Architecture & Node Tree

### One Binary, Two Composable Roles
`turnoutd` runs **both** roles by default over one outbound `iroh` connection, advertising detected capabilities on handshake:
*   **`runner` role:** Executes Workspaces, Git/CAS sync, ACP harnesses, PTYs, and port tunnels.
*   **`provider` role:** Implements `ComputeProvider` (`provision`, `start`, `stop`, `destroy`, `status`) against local/LAN hypervisors:
    *   **Incus (connected):** Local Unix socket (`/var/lib/incus/unix.socket` or `unix.socket.user`) or HTTPS API; pullable Fedora 45 Cloud VMs (`images:fedora/45/cloud`) by default, plus Incus and native OCI containers (`oci:<ref>`), with `cloud-init.user-data`, storage pool, disk size, and extra config overrides.
    *   **Docker / Podman Engine API (connected):** Unix socket or HTTP(S) Engine API, running containers (and `krun`/`kata` microVMs where configured) from pullable OCI images (default `registry.fedoraproject.org/fedora:45`).
    *   **OCI containers & microVMs (built-in):** rootless Podman (preferred) or Docker; one labelled long-lived container or KVM microVM (`--runtime krun` / `kata-runtime` when `/dev/kvm` is accessible) per sandbox with its own network, limits, and no host mounts. Standard containers share the host kernel (said so in the UI); microVMs run their own kernel.
    *   **Tart macOS VMs (built-in):** Apple Silicon Macs via `Virtualization.framework`; instant APFS copy-on-write clones with full kernel and session isolation.
    *   Incus and remote Docker/Podman are **connected** backends: the Hub drives their APIs.

**Deployment Profiles:**
*   **Workstation / Laptop:** `runner` + `executor` (default).
*   **Sandbox host:** `--run-chats off` (built-in sandboxes only: Podman/Docker containers & `krun`/`kata` microVMs, Tart). Incus and remote Docker/Podman are driven by the Hub itself (sandbox backends), directly or through a node that forwards to them (route; needs no role).
*   **Spawned VM / Container / MicroVM:** `--host-sandboxes off` (runner only).

### Node Tree (`parent_node_id`) & Isolation Tiers
*   **Root Nodes (`parent_node_id IS NULL`, `isolation_tier = 'host'`):** Persistent personal machines and hypervisor hosts.
*   **Child Nodes (`parent_node_id = <host_id>`, `isolation_tier = 'sandboxed'`):** Ephemeral VMs/containers spawned by a parent's `provider` role. The Hub mints a one-time join token bound to the child Node ID; when the guest `turnoutd` dials home, it nests automatically under its parent host in the UI.

### Desktop Smart Attach
Tauri v2 imports `turnout-daemon` as a library:
1. Both standalone `turnoutd` and Desktop read the same `iroh` identity from `~/.local/state/turnout/node.key` (XDG base directories).
2. On launch, Desktop checks `$XDG_RUNTIME_DIR/turnout/daemon.sock` (`~/.local/state/turnout/daemon.sock` without a runtime dir): if standalone `turnoutd` is running, Desktop attaches to it; otherwise Desktop starts `turnout-daemon` in-process and minimizes to the system tray on window close.

---

## 4. Two-Layer Data Sync (Bare Git + BLAKE3 CAS)

**Invariant:** Device switching (PC ↔ Mobile) requires zero file sync. File sync only happens when moving compute between Nodes or persisting ephemeral VMs. **The Hub is the authoritative vault.**

### Layer 1: Hub Bare Git Remote (Committed History)
*   Each project has a bare repo on the Hub: `/var/lib/turnout/repos/<project-id>.git`.
*   Hub pipes `git upload-pack --stateless-rpc` and `git receive-pack --stateless-rpc` over authenticated `iroh` streams.
*   `turnoutd` exposes a loopback HTTP proxy (`http://127.0.0.1:<port>/git/<project>`) registered as the `turnout` Git remote. Real commits push to `turnout` in the background; `origin` (GitHub) is never mutated implicitly.

### Layer 2: BLAKE3 CAS Vault (Dirty Working Tree Only)
*   **Never stores `.git` objects or build artifacts.**
*   On sync (after ACP turn, debounced save, or manual button), `turnoutd` runs `git status --porcelain -z -uall` (respecting `.gitignore`), hashes dirty/untracked files plus `.turnout.toml` `include_ignored` files (e.g., `.env.local`) with `blake3`, uploads missing blobs to the Hub, and commits a monotonic manifest (`seq: N`) anchored to `base_commit`:

```json
{
  "seq": 42,
  "branch": "feat/auth-api",
  "base_commit": "a1b2c3d4e5f6",
  "files": { "crates/auth/src/routes.rs": "blake3:9f86d0..." },
  "deleted": ["crates/auth/src/old.rs"],
  "env_files": { ".env.local": "blake3:7d865e..." }
}
```

*   **Hydration on Target Node:** `git fetch turnout` → checkout `base_commit` → download referenced BLAKE3 blobs → write files & remove `deleted` paths.
*   **Local PC Worktrees:** Anchor repo stays clean at `~/code/<repo>`; agent worktrees live in visible sibling dirs (`~/code/<repo>-turnout/<branch-slug>`).

---

## 5. GitHub & PR Integration ("Always Pull")

*   **Centralized Auth:** Only the Hub holds GitHub credentials (`octocrab`). Ephemeral VMs push to `turnout` over `iroh`; the Hub pushes to `origin` on user action.
*   **Continuous Upstream Sync:** Hub polls GitHub every 30–60s using conditional `ETag` headers (plus optional webhooks) and runs `git fetch origin --prune` into the bare repo.
*   **Smart Workspace Sync:**
    *   **Idle & clean worktree:** Auto fast-forwards silently in the background.
    *   **Pre-flight:** Pulls and fast-forwards clean branches before starting a new Block.
    *   **Active or dirty worktree:** Never clobbers. Surfaces a `behind origin` badge with a 1-click **Agent-Managed Rebase** Block (snapshots CAS → rebases with agent conflict resolution → restores dirty files).
*   **PR Workflows:**
    *   Bind live PR status, CI check dots, and review counts to Branch Graph lanes.
    *   Pull any teammate's open PR straight into a local worktree or ephemeral VM.
    *   1-click **Push & Open PR** (auto-drafted from Block summary/diff), **Address Reviews** (Block pre-loaded with unresolved inline comments), and **Fix CI** (Block pre-loaded with failing Actions logs).

---

## 6. Unified Block Model, Scheduler & Offline Mode

### Unified Block Primitive
*   **`kind`:** `chat` | `task` | `plan` | `merge`.
*   **Visual Weight on Branch Graph:** `0 files` → collapsible micro-dot; small diff / plan → compact pill; major diff / dependency parent / approval gate → full card.
*   **Plan Mode:** Read-only ACP harness outputting a structured checklist with **Run Here** or **Explode to Branch Graph** (creates linked `planned`/`blocked` Blocks).
*   **Agent-Managed Merge Block:** Fast-forwards/merges if clean; on conflict, boots an ACP agent with both parent Blocks' goals and diffs, resolves conflicts, runs `check_cmd`, and pauses at `needs_approval`.

### Two-Layer Scheduler & Concurrency Matrix
*   **Same branch + Same Node:** Parallel allowed (shares local worktree; increments lease `active_count`; single CAS watcher).
*   **Different branches (any Nodes):** Parallel allowed (independent worktrees and leases).
*   **Same branch + Different Nodes:** **FIFO queue (`lease_queue`)**. Second Node waits until `active_count == 0`, active Node flushes final Git + CAS snapshot, and Hub transfers lease.
*   **Layer 1 (Logical DAG):** `block_dependencies` (`parent -> child`, optional `require_approval` gate).
*   **Layer 2 (Branch Lease):** Grants/queues `(project_id, branch)` leases once Layer 1 marks a Block runnable.

### Offline Mode & Lease Epochs (Fencing Tokens)
*   Desktop UI routes through local `turnoutd` backed by `~/.local/state/turnout/local_cache.db` + outbox.
*   Offline Blocks/events use locally generated **UUIDv7/ULID** IDs and run local ACP harnesses with full local DAG scheduling.
*   Every branch lease carries a monotonic **`lease_epoch`**:
    *   **Manual Force Unlock:** Increments `lease_epoch` on the Hub, revokes the offline Node, and grants the new epoch to another Node from the last synced `seq`.
    *   **Reconnect Reconciliation:**
        1. New offline branches → push & merge into Hub cleanly.
        2. `base_epoch == current_epoch` & `base_seq == current_seq` → silent fast-forward.
        3. `base_epoch < current_epoch` (Force Unlock occurred) → Hub **never overwrites or discards**. Auto-quarantines offline commits, CAS files, and chats into `<branch>-offline-<node>` with a 1-click **Agent-Managed Merge Block**.

---

## 7. Permissions, Credentials & Project Config

### Opinionated Permission Profiles
*   **`isolation_tier == 'sandboxed'` (VMs / MicroVMs / Incus):** Defaults to `bypass` — passes native CLI bypass flags (`--dangerously-skip-permissions` / `--permission-mode bypassPermissions` for Claude Code; `--dangerously-bypass-approvals-and-sandbox` for Codex CLI).
*   **`isolation_tier == 'host'` (Laptop / Desktop):** Defaults to `auto` (opinionated auto-approve, with explicit opt-in toggle for raw bypass).

### Harness Profiles (Nix Home Manager Friendly)
Hub stores encrypted **Harness Profiles** (CLI OAuth/API credentials, structured MCP server JSON, optional global instructions).
*   **Persistent Hosts (`mode = inherit`, default):** `turnoutd` **never writes to `$HOME` dotfiles** (preserving Nix Home Manager / Stow). Injects Turnout MCPs over ACP session config.
*   **Ephemeral VMs (`mode = materialize`, default):** Guest `turnoutd` pulls the encrypted profile over `iroh` into a RAM-only `tmpfs` and sets `CLAUDE_CONFIG_DIR` / `XDG_CONFIG_HOME` so secrets never touch disk.

### Repo Config (`.turnout.toml`)
```toml
setup_cmd = "pnpm install --frozen-lockfile"   # Run on cold VM / fresh worktree
check_cmd = "cargo test"                       # Run by Agent-Managed Merge Blocks
include_ignored = [".env.local", ".env.test"]  # Included in BLAKE3 CAS snapshots

[commit]                                       # Suggested commit messages; default: like the latest commits
style = "conventional"                         # Conventional Commits: feat(ui): add a button
prompt = "Write in German."                    # Own instructions, instead of a style or on top of it
```

---

## 8. Tunnels, Port Assignment & ACP Handoffs

*   **Port Blocks per Chat:** Every chat gets its own block of 10 ports from its node's pool (20000–32759), injected via `PORT`, `API_PORT`, `DB_PORT`, and `TURNOUT_PORT_OFFSET`; chats on one branch share the folder, not the ports. The node finds what really listens and reports it.
*   **Multiplexed over `iroh`:**
    *   **Web Preview:** Hub reverse-proxies `<branch>.<project>.turnout.local` to the Node port.
    *   **PTY Terminal:** shells on a branch's folder on the node that has it (not on a chat; several per branch), `portable-pty` + 64KB ring buffer streamed to `@xterm/xterm`.
    *   **GUI Apps:** a private headless `sway` screen per chat (Xwayland inside); agents see and drive it with `desktop_*` tools (Wayland + AT-SPI, from the daemon); the user watches and takes over through `wayvnc`, relayed by the daemon, in `noVNC` (`docs/Computer_Use.md`).
    *   **TCP Forward:** `turnout forward <branch> <port>` tunnels raw TCP through Hub to target Node.
*   **Cross-Harness ACP Handoff:** Hub owns canonical `session_events`. Switching harnesses mid-Block (e.g., Claude → Codex) synthesizes a Handoff Context Block (goal, decisions, `git diff --stat`, recent turns) and injects it into the new ACP session.

---

## 9. Core SQLite Schema (`sqlx` Migrations)

```sql
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;

CREATE TABLE projects (
    id              TEXT PRIMARY KEY,       -- UUIDv7
    name            TEXT NOT NULL,
    bare_repo_path  TEXT NOT NULL,
    origin_url      TEXT,
    github_owner    TEXT,
    github_repo     TEXT,
    default_branch  TEXT NOT NULL DEFAULT 'main',
    created_at      INTEGER NOT NULL
);

CREATE TABLE nodes (
    id                TEXT PRIMARY KEY,     -- UUIDv7
    parent_node_id    TEXT REFERENCES nodes(id) ON DELETE SET NULL,
    name              TEXT NOT NULL,
    endpoint_id       TEXT UNIQUE,          -- iroh EndpointId (null while provisioning)
    isolation_tier    TEXT NOT NULL,        -- 'host' | 'sandboxed'
    capabilities_json TEXT NOT NULL,        -- { runner: {...}, providers: [...] }
    provider_instance TEXT,                 -- VM/container ID on parent provider
    status            TEXT NOT NULL,        -- 'provisioning'|'online'|'offline'|'destroying'
    last_seen_at      INTEGER NOT NULL
);

CREATE TABLE branch_leases (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    holder_node_id  TEXT REFERENCES nodes(id),
    lease_epoch     INTEGER NOT NULL DEFAULT 1, -- Fencing token (incremented on Force Unlock)
    active_count    INTEGER NOT NULL DEFAULT 0, -- Parallel local blocks on holder_node_id
    latest_seq      INTEGER NOT NULL DEFAULT 0,
    base_commit     TEXT,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

CREATE TABLE cas_snapshots (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    lease_epoch     INTEGER NOT NULL,
    base_commit     TEXT NOT NULL,
    manifest_json   TEXT NOT NULL,
    created_by_node TEXT REFERENCES nodes(id),
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch, seq)
);

CREATE TABLE blocks (
    id              TEXT PRIMARY KEY,       -- UUIDv7 (safe for offline creation)
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    parent_branch   TEXT,
    title           TEXT NOT NULL,
    kind            TEXT NOT NULL,          -- 'chat' | 'task' | 'plan' | 'merge'
    status          TEXT NOT NULL,          -- 'planned'|'blocked'|'queued_for_lease'|'running'|'needs_approval'|'completed'|'failed'
    harness         TEXT NOT NULL,
    permission_mode TEXT NOT NULL,          -- 'auto' | 'bypass' | 'ask'
    target_node_id  TEXT REFERENCES nodes(id),
    plan_mode       INTEGER NOT NULL DEFAULT 0,
    files_changed   INTEGER NOT NULL DEFAULT 0,
    lines_added     INTEGER NOT NULL DEFAULT 0,
    lines_deleted   INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE block_dependencies (
    parent_block_id  TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    child_block_id   TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    require_approval INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (parent_block_id, child_block_id)
);

CREATE TABLE lease_queue (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      TEXT NOT NULL,
    branch          TEXT NOT NULL,
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    target_node_id  TEXT NOT NULL REFERENCES nodes(id),
    enqueued_at     INTEGER NOT NULL
);

CREATE TABLE session_events (
    id              TEXT PRIMARY KEY,       -- UUIDv7
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    event_type      TEXT NOT NULL,          -- 'user_prompt'|'agent_msg'|'tool_call'|'diff'|'handoff'|'approval_req'|'approval_res'
    payload_json    TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE github_prs (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    pr_number       INTEGER NOT NULL,
    branch          TEXT NOT NULL,
    title           TEXT NOT NULL,
    state           TEXT NOT NULL,          -- 'draft' | 'open' | 'merged' | 'closed'
    ci_status       TEXT,                   -- 'pending' | 'success' | 'failure'
    unresolved_cnt  INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, pr_number)
);

CREATE TABLE harness_profiles (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    encrypted_blob  BLOB NOT NULL,          -- Encrypted creds + MCP JSON + config overlay
    updated_at      INTEGER NOT NULL
);

CREATE INDEX idx_session_events_block ON session_events(block_id, seq);
CREATE INDEX idx_lease_queue_branch ON lease_queue(project_id, branch, id);
CREATE INDEX idx_nodes_parent ON nodes(parent_node_id);
```

---

## 10. Explicitly Out of Scope for V1

*   **Multi-user / RBAC / shared runner isolation:** Deferred; V1 is single-user with GitHub PRs handling team collaboration.
*   **In-app self-modification / extension system:** UI shadowing, `~/.config/turnout/` overlays, and sidecar DBs deferred post-V1.
*   **Push notification infrastructure:** Web Push / webhook alerts deferred.