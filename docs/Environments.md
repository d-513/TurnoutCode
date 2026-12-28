# Project environments: toolchains, dotfiles, secrets

Proposal, 13 December 2026. Nothing in here is built yet unless it is under "How it works today". Code references are to commit
`6db9a32`.

> **Fixed right after this was written:** `setup_cmd` now runs (after uncommitted files are restored, without a time limit, again after
> a failure or when the command changes, with its output in the chat); mistakes in `.turnout.toml` are shown in the chat; every branch in
> a sandbox has its own clone; agents, terminals and setup no longer inherit Turnout's own variables. "How it works today" below
> describes the state before that. `check_cmd` runs too (`runner/check.rs`).
>
> **Built on 19 December 2026: Nix on computers and in sandboxes** (`runner/nixenv.rs`, "Nix environment" below). Decided: Nix is the
> basic approach; on a computer Turnout never installs or changes anything, it only enters the repo's dev shell when the repo declares
> one. Containers are out, prepared sandbox images are undecided, mise and version files are still proposals.

## Decided (13 December 2026)
These win over anything below that still says otherwise.

**Tools and packages are two different things.**

| | Tools | Project packages |
|---|---|---|
| Examples | Node, pnpm, Rust, system libraries | `node_modules`, `.venv`, cargo crates |
| Come from | `flake.nix`, `mise.toml`, version files | The lockfile: `pnpm install`, `uv sync`, `cargo fetch` |
| Live in | The computer, or the sandbox's base copy | The branch's own folder |
| On your computer | Ask once per project, again when the defining files change. Never installed system-wide | Just runs: it stays in the project folder, like the agent's own work. Ask first for a pull request from someone else |
| In a sandbox | Automatic | Automatic |
| Shown as | "Tools: Node 24 from flake" | A setup step in the chat |

- **`check_cmd` does not block merges.**
- **Prepared sandboxes: yes.** One base and one per active project, removed after 14 unused days.
- **Dotfiles in sandboxes: not now.** What matters is the agents' own setup (settings, MCP servers, sign-in), which Settings → Agents
  covers and now also compares with every node.
- **Order of work:** package install from lockfiles, then flake and mise tools, then prepared sandboxes.

## Short version
1. **Today `.turnout.toml` does almost nothing.** `setup_cmd` never runs, nothing runs `check_cmd`, and only `include_ignored` works.
   Fix that first.
2. **Detect instead of configure.** Most repos already say what they need (`flake.nix`, `mise.toml`, `.nvmrc`, lockfiles). Turnout
   should read that, and use `.turnout.toml` only for corrections.
3. **Nix is the preferred path, never a requirement.** A repo with a flake gets its dev shell for agents, terminals and setup, on
   computers and in sandboxes. A repo without one gets mise in sandboxes and your own tools on computers.
4. **Make sandboxes fast by copying, not installing.** Prepare one sandbox per project, stop it, and copy it on ZFS.
5. **Never touch your home directory on a computer.** In sandboxes, optionally apply one small dotfiles repo.

## How it works today
### Nix environment
A folder's tools come from Nix when the repo says so, never from an installation by Turnout. In this order, the first that applies:

| In the repo | Environment |
|---|---|
| `[env] nix = false` | none (the plain environment) |
| `[env] flake = ".#ci"` | `nix print-dev-env .#ci` |
| `[env] packages = ["nodejs_22", "nodePackages.pnpm"]`, optional `nixpkgs = "github:NixOS/nixpkgs/nixos-25.05"` | a `mkShell` with those nixpkgs attributes, from the registry's `nixpkgs` unless `nixpkgs` is given |
| `.envrc` with `use flake [ref]` (only that line is read, nothing else of direnv) | that flake, default `.` |
| `flake.nix` in the root | `.` |

```toml
[env]
flake = ".#ci"        # or packages = [...] (+ nixpkgs), or nix = false
```
- `nix print-dev-env --json` runs in the background before the first prompt (like `setup_cmd`, which then runs inside the environment).
  The chat shows a note: "Preparing the flake's dev shell (.)" with Nix's last lines, then "Using the flake's dev shell (.)". The first
  build can take minutes; the app is never blocked.
- Its exported variables go to the agent, terminals, `setup_cmd`, the check and every process of the chat, after dropping the shell's
  own (`HOME`, `SHELL`, `TMPDIR`, `TERM`, build attributes); the process's `PATH` is kept behind the shell's. `TURNOUT_*` never passes.
- No Nix, an evaluation error or a failed build: a failed note with the reason ("Nix is not installed, so the plain environment is
  used"), and the chat goes on in the plain environment. The next chat start tries again.
- Nix is used as the user configured it: nothing is accepted for the flake (`--accept-flake-config` is never passed), no `flake.lock`
  is written into the folder (a flake needs its files tracked by git, as for any `nix develop`), nothing is asked. Nix builds go to
  the Nix store; a profile per environment under `<state_dir>/nixenv/` keeps them from being collected.
- Cached by a hash of `[env]`, `flake.nix`, `flake.lock`, the other `*.nix` files and `nix/`; a change makes a new environment at the
  next chat start. A live agent keeps the old one until it restarts.
- Not built: mise, version files, devenv, prepared sandboxes (a sandbox runs the same code: it works if Nix is in the guest, else the note).

### `.turnout.toml`
```toml
# Repo root. All keys are optional (`[env]` is described above). One typo in a key name discards the whole file.

setup_cmd = "pnpm install --frozen-lockfile"
#   Meant to run once, in a new checkout. TODAY IT NEVER RUNS (see below).

check_cmd = "cargo test"
#   Turnout never runs this. Three prompts (rebase, offline merge, fix CI) tell the agent to
#   "run the repo check_cmd". The value is not in the prompt; the agent has to find this file.

include_ignored = ["config/local.json", "*.pem"]
#   Works. Gitignored files that follow a branch when it moves to another computer or sandbox.
#   `.env` and `.env.*` at any depth are always included, so don't list them.
```

| Key | Blueprint §7 | Really implemented |
|---|---|---|
| `setup_cmd` | Run on a cold VM or fresh worktree | The code exists (`runner/workspace.rs:274-282`, `:627`) but is unreachable. The Hub always sends an empty config (`scheduler/engine.rs:326`), the node treats that as "config given" (`runner/mod.rs:242`), and so never reads the file. Tests pass `None`, which is why they are green. |
| `check_cmd` | Run by agent-managed merges | Words in prompts only: `scheduler/ops.rs:663`, `scheduler/daemon.rs:735`, `api/projects.rs:564`. |
| `include_ignored` | Included in snapshots | Implemented: `cas/src/snapshot.rs:90-115`, re-read on every sync (`runner/cas_sync.rs:158`). Exact paths or `*`, `**`, `?`, `[abc]` globs. Files only; a directory name does nothing. |

If the first row were fixed with a one-line change, these would surface next:
- **A failed setup is skipped on retry.** The checkout already exists by then, so it no longer counts as new (`workspace.rs:240`,
  `:274`) and the agent starts in a half-installed project.
- **Two-minute limit.** Setup runs inside the request that starts a chat, which times out after 120 s (`hub/src/transport/mod.rs:54`).
  It also holds a lock that blocks every other project on that node (`workspace.rs:228`).
- **Wrong order.** Setup would run before uncommitted files and `.env` are restored (`runner/mod.rs:234-251`).

**Typos.** The parser rejects unknown keys (`protocol/src/config.rs:8`). The node then ignores the *whole* file and writes a warning to
its own log (`workspace.rs:613-624`). You see nothing, and your `include_ignored` files quietly stop syncing.

### Does a repo's `flake.nix`, `.envrc` or `mise.toml` take effect?
No. Agents start with `sh -c 'cd <dir> && exec <agent>'` (`runner/acp.rs:534`) and terminals start your login shell
(`runner/pty.rs:147-155`). Both inherit the environment **the node process was started with**, plus ports and agent profile variables.
So:
- A chat sees whatever is installed on the computer. An interactive terminal may also pick up direnv, if your shell hooks it.
- If you start Turnout inside `nix develop`, *Turnout's* dev shell leaks into every project.
- Turnout loads its own `.env` into its process (`daemon/src/main.rs:7`), and nothing strips it before starting agents. With a dev
  setup, agents on your computer therefore inherit `GITHUB_TOKEN`, `TURNOUT_SECRET_KEY`, `TURNOUT_API_TOKEN` and Turnout's own
  `DATABASE_URL`, which can point another project's tools at Turnout's database.

### Sandboxes
Sandboxes come from two families. **Built-in**: Turnout runs them itself on one of your computers: OCI containers and Linux KVM microVMs (`--runtime krun` / `kata-runtime`) with Podman or Docker (`executor/oci.rs`), and Apple Virtualization macOS VMs via Tart on Apple Silicon (`executor/tart.rs`). **Connected**: Incus (VMs and containers, including native OCI container pulls) and Docker/Podman Engine API, which the Hub drives through their APIs. All backends use native pullable defaults (Fedora 45 `registry.fedoraproject.org/fedora:45` for OCI, `images:fedora/45/cloud` for Incus, `ghcr.io/cirruslabs/macos-sequoia-base:latest` for Tart), respect per-repo `.turnout.toml` `[sandbox]` overrides and Hub `sandbox_default_*` settings, and either use a baked `turnoutd` (`/etc/turnout/baked-daemon`, `$PATH`, `/opt/turnout/turnoutd`) or transparently inject only `turnoutd` (`turnout_protocol::sandboxes::bootstrap_script`) without touching system packages. An optional Fedora 45 dev image template lives in `sandboxes/Containerfile` (`make sandbox-image`).

Containers share the computer's kernel. They get their own network, no host folders, no `--privileged`, `no-new-privileges` and CPU,
memory and process limits, but a kernel bug is a way out that a microVM closes. Rootless Podman keeps such an escape inside an
unprivileged user; rootful Docker does not, and the backend's detail says so. A container keeps its files across restarts (the
bootstrap runs once) and loses them when the sandbox is destroyed.

| Question | Today |
|---|---|
| Image | `images:debian/13`, or whatever you type (`provider/incus.rs:27`, `:421`) |
| Installed | git, curl, ripgrep, procps, Node 24 and the Claude agent (`incus.rs:482-506`). No compiler, no pnpm, no Nix, no other agent |
| Caching | None. Incus caches the base image; apt, Node and npm are downloaded again for each sandbox. Time not measured (I created no instances) |
| Shared Nix store or package cache | None |
| Fast path | `copy:<instance>` is supported as an image, but you have to build and maintain that instance by hand |
| Checkout | One clone per project (`workspace.rs:190`). A chat on a second branch reuses it **without switching branch** (`:240-254`), so it works on, and pushes, the wrong code |

### Agent config files
The node finds a fixed list of files (`agent_config.rs:44-74`): instructions, settings, login, and for Claude also agents and commands.
You import them into an encrypted Hub profile per agent (`api/access.rs`). Then:
- **On a computer**, files are not written and Turnout's instructions are not applied; only variables and MCP servers are passed
  (`runner/profile.rs:111`). This follows the blueprint and suits Home Manager.
- **In a sandbox**, files go to a RAM-backed directory that is deleted afterwards. Because that also moves `XDG_CONFIG_HOME`
  (`profile.rs:151`), anything in the sandbox's `~/.config` is **invisible** to agents and to terminals of running chats. Any dotfiles
  feature has to fix this first.
- Claude `skills/` are not in the list. Global instructions that describe your computer ("this is NixOS, use Incus") are copied
  unchanged into a Debian sandbox, where they are wrong.

## Three layers, kept separate
| Layer | Belongs to | On your computer | In a sandbox |
|---|---|---|---|
| **1. Toolchain and packages** | The repo, in git | Enter the repo's dev shell if it has one, otherwise use what is installed. Never install system tools; say what is missing. Project packages (`node_modules`, `.venv`) go in the worktree | Install everything: Nix or mise, then packages. Disposable, so no questions asked |
| **2. Personal dotfiles** | You, in your dotfiles repo | **Nothing.** Home Manager already did it | Optional: apply one small repo. Must not change project tool versions |
| **3. Secrets** | You, in the Hub | Passed as variables to the process that needs them | Same, in RAM. Never in a prepared copy, never in `.turnout.toml` |

- Agent config (instructions, settings, MCP) stays under Settings → Agents; a dotfiles script should not overwrite it.
- `.env` files are the grey area. They travel with the branch, and the Hub stores them **unencrypted** with other uncommitted files.
  Fine for development values, not for production keys.
- Services (Postgres, Redis) belong to layer 1 but need starting, with per-branch ports. On a computer, only when you ask.

## Recommendation
### Detection order
Turnout picks a **toolchain** and an **install step** separately. First match wins, and the UI shows what matched and why.

**Toolchain**

| # | Found in repo | What Turnout does |
|---|---|---|
| 1 | `[env]` in `.turnout.toml` | What it says, including `use = "none"` |
| 2 | `flake.nix` with a dev shell | Run agent, terminal and setup inside `nix develop`. On a computer only if Nix is installed. In a sandbox, install Nix |
| 3 | `mise.toml`, `.tool-versions` | `mise exec`. Install mise in sandboxes; on a computer only use it if present |
| 4 | `.nvmrc`, `package.json` `engines`, `rust-toolchain.toml`, `.python-version`, `go.mod` | Sandbox: install that version with mise (off by default in mise, so Turnout enables it). Computer: compare with what is installed and warn |
| 5 | Nothing | Base image tools or your computer's tools, as today |

`devenv.nix`, `devbox.json` and `.devcontainer/` are recognised and shown ("found, not used") with a suggestion. `.envrc` is arbitrary
shell and often holds secrets, so it is used only on a computer where direnv is installed and you already allowed it.

**Install step**, from the lockfile: `pnpm-lock.yaml` → `pnpm install --frozen-lockfile`, `package-lock.json` → `npm ci`, `bun.lock`,
`yarn.lock`, `uv.lock` → `uv sync`, `Cargo.lock` → `cargo fetch`, `go.sum` → `go mod download`. Several can apply. `setup_cmd` replaces
them all. Turnout remembers a hash of the inputs, so a changed lockfile runs it again and an unchanged one costs nothing.

**A flake may be incomplete.** This repo is an example: its flake only supplies the desktop libraries, while Rust, Node and pnpm come
from your computer. On your PC that works; in a sandbox, `cargo` would be missing. After entering the dev shell Turnout should check
for the tools the lockfiles imply, fill gaps with mise in sandboxes, and say so.

**Trust.** Dev shells, mise files and install scripts run code from the repo. In a sandbox that is fine. On a computer, ask once per
project, and again when the files that define the environment change, like `direnv allow`. This matters most for pull requests.

### Nix: how opinionated?
- **Opinionated:** a flake beats everything else; Turnout installs Nix in sandboxes by itself; "Add a Nix dev shell" starts a chat that
  writes a flake for a repo without one. New projects can start with a small template.
- **Not required:** no flake means no Nix, no prompt and no slower start. Turnout itself never depends on Nix.
- **Sandbox image stays Debian.** Ready-made npm and pip binaries (Playwright browsers, Electron) expect normal Linux paths and work
  there. On NixOS they need `nix-ld` or a packaged version, so a NixOS sandbox would move that problem into every project.

Honest costs, measured on this PC on 13 Dec 2026 with a fast connection:

| What | Cost |
|---|---|
| Entering a ready dev shell (this repo) | 0.4 to 2.3 s. Add this to each agent start, or cache the variables |
| First time, empty store: Node 24 + pnpm + git | 9 s, 710 MB (package index was already downloaded) |
| Then adding Rust + OpenSSL | 11 s more, 1.5 GB in total |
| This repo's WebKit development package | 950 MB on its own |
| A package missing from the public cache | Compiled locally: minutes to hours |

- **Disk:** copies on ZFS share blocks, so ten sandboxes from one prepared copy cost little. Ten separate installs cost ten times.
- **Garbage collection:** a dev shell can be cleaned up while still wanted. Turnout must register it as in use and remove that later.
- **macOS:** Nix works, but packages are less complete and Apple tools still come from Xcode. This repo's flake is Linux-only, so a Mac
  gets "flake has no shell for this system" and must fall through to the next row rather than fail.
- **Unfree packages** (CUDA, some editors) are refused unless the flake allows them. Flakes also ignore files git doesn't know yet, so
  a new `flake.nix` fails until it is added. Both errors deserve a plain explanation in the UI.
- **Nix in an Incus container:** its build isolation needs nested containers. Either set `security.nesting=true`, or turn Nix's
  isolation off inside the sandbox, as the installer's container instructions do. I suggest the second: the sandbox is already the
  boundary. A VM has neither problem. This needs a test before we promise it.

### Dotfiles
On computers: nothing, ever. In sandboxes, follow the convention shared by Codespaces, Coder and Ona: one repo address in Settings,
cloned into new sandboxes, then run `install.sh`, `bootstrap.sh` or `setup.sh`. Opinionated extra: if the repo is a flake with a
`homeConfigurations.turnout` output, activate that instead.

- Do **not** apply your desktop Home Manager config. It brings desktop apps, gigabytes and machine-specific settings. Make a small
  separate output for user `root` in `/root`: shell, git aliases, editor.
- Sandboxes have no GitHub login. A private dotfiles repo has to come through the Hub, like project code does.
- A failure is a warning. It must never stop a chat. Dotfiles apply after the project environment, and the project's tools win.

### Caching and prepared copies
1. **On computers:** nothing to build. Package managers and Nix already share downloads between worktrees.
2. **Base sandbox:** on first use, build one with git, Node, the agents, mise and Nix. Stop it and copy it for every new sandbox.
   Rebuild when Turnout's recipe changes, or weekly.
3. **Project sandbox:** copy the base, clone the default branch, set up the toolchain, install packages, stop. New sandboxes copy this,
   switch branch and rerun the install step, which then mostly has nothing to do.
   - The key is a hash of the recipe, `[env]`, `flake.lock`, `mise.toml` and lockfiles. Build in the background.
   - If a build fails, keep using the last good one and show a warning.
   - No secrets and no dotfiles inside. The copy must be made *before* the node joins the Hub: a copy of a joined sandbox would carry
     the original's identity (`/var/lib/turnout`). Machine id and SSH host keys must be reset too.
4. **Later, if downloads hurt:** a read-only Nix binary cache on your PC that sandboxes reach over the Incus network.

On your PC the ingredients are there: the Incus pool is ZFS and your Incus project allows nesting. Its settings do not allow instance
*snapshots* (blocked by default in restricted projects), so the plan uses **copies of a stopped instance** instead.

### What others do (checked 13 Dec 2026)
| Product | Setup | Cache | Personal config |
|---|---|---|---|
| Claude Code cloud | Setup script; about 5 min or it isn't cached | Disk snapshot, about 2 days | `~/.claude` is not carried over |
| Codex cloud | Automatic for common package managers, or a script; a maintenance script on resume | Up to 12 h | Not covered; secrets exist only during setup |
| Cursor cloud | Base script (slow changes) and install script (per repo), both repeatable | Snapshot; falls back to last good build | Secrets in dashboard |
| Codespaces, Coder | Dev container or template | Prebuilds | Dotfiles repo with install script |
| Ona (Gitpod) | Dev container plus tasks | Prebuild, kept 5 days; no user secrets | Dotfiles repo |

Common pattern, copied here: prepare the machine and the repo separately, and keep files but not running processes.

## `.turnout.toml` v2
Everything is optional and the three old keys keep working. Most repos need no file.
```toml
check_cmd = "make lint test"              # Turnout runs this before a merge and shows the result
include_ignored = ["config/local.json"]

[env]
use = "auto"                              # auto | nix | mise | none
shell = "default"                         # which dev shell of the flake

[setup]
install = "pnpm install --frozen-lockfile"  # new name for setup_cmd; must be safe to run again
inputs = ["pnpm-lock.yaml", "patches/**"]   # run again when these change
timeout_minutes = 20

[sandbox]                                 # ignored on computers
kind = "container"                        # or "vm", e.g. for Docker
apt = ["postgresql-client"]               # system packages without Nix

[services]
start = "docker compose up -d --wait"     # offered as a button on computers, automatic in sandboxes
stop = "docker compose down"
```

Rules: an unknown key is a warning you can see, and the rest still applies. No secrets. `setup_cmd` and `install` together is an error.

Two compatibility traps. Older nodes reject a whole file that has new keys, so tolerant parsing must ship first. And the old config is
part of a fixed binary message (`protocol/src/rpc.rs:300`), so adding fields to that struct breaks older nodes. Parse v2 on the node,
from the checkout, as its own type, and leave the message alone.

### UI it needs
- **In the chat:** a "Preparing environment" step with a live log before the agent starts. On failure: log, *Try again*, *Start
  anyway*, *Let the agent fix it*.
- **Project → Environment:** what was detected and from which file, missing tools, warnings from `.turnout.toml`, last setup, *Run
  again*, and the prepared sandbox's age, size and *Rebuild*. A "save as `.turnout.toml`" button, so nobody writes it from scratch.
- **Trust prompt** on computers, with the files and commands that will run. **Settings:** dotfiles repo, with the last result.

## Staged plan
| # | Step | Size |
|---|---|---|
| 1 | **Make the file honest.** Node reads it from the checkout; setup runs after files are restored, outside the 120 s request, with a log and a "done" marker so failures are retried. Typos become visible warnings. Put the `check_cmd` value in the prompts. Stop passing Turnout's own variables to agents | 2–3 days |
| 2 | **Detect and install.** Lockfile table, input hash, Environment page (read-only), trust prompt | 3–4 days |
| 3 | **Nix dev shells on computers.** Agents, terminals and setup run inside; cached; falls through cleanly | 2–3 days |
| 4 | **Base sandbox copy.** Includes fixing one-clone-per-project | 3–4 days |
| 5 | **Nix and mise in sandboxes**, then prepared project copies | 5–7 days |
| 6 | **Dotfiles in sandboxes**, after fixing `XDG_CONFIG_HOME` | 1–2 days |
| 7 | Services, local Nix cache, "write me a flake" chat | later |

Sizes are rough, for one person. Steps 1 and 3 give most of the value on your own computers. The wrong-branch bug in sandboxes
shouldn't wait for step 4.

## Still open
1. **If setup fails, start the agent anyway?** Today it does, with the output shown in the chat.
2. **Are Macs in scope for Nix?** If so, flakes need Mac shells and that step needs testing there.

## Rejected
- **Nix required for everyone:** most repos have no flake, and Turnout would be unusable for them on day one.
- **Dev containers as the base:** needs Docker inside sandboxes and fits worktrees on NixOS badly. Reading them as a hint is enough.
- **devenv or Devbox as the standard:** good tools, but a layer on top of Nix with their own files. A plain flake covers it.
- **Mounting your `/nix/store` in sandboxes:** your Incus project only allows folders under your home, every path in the store would be
  readable, and Nix's overlay store is experimental and requires the shared store not to change.
- **Giving sandboxes your Nix daemon:** they could start builds on your PC and fill its disk; the needed proxy is blocked as well.
- **NixOS sandbox images:** 270 MB instead of 100 MB, and downloaded binaries stop working. Available by typing the image name later.
- **Copying `$HOME` dotfiles from a computer:** picks up secrets and links into `/nix/store` that don't exist in the sandbox.

## Sources
Read 13 Dec 2026. Undated pages are living documents.

- Cloud agents: [Claude Code environments](https://code.claude.com/docs/en/cloud-environments.md) · [Codex environments](https://learn.chatgpt.com/docs/environments/cloud-environment) · [Cursor setup](https://cursor.com/docs/cloud-agent/setup.md)
- Dotfiles and prebuilds: [Codespaces](https://docs.github.com/en/codespaces/setting-your-user-preferences/personalizing-github-codespaces-for-your-account) · [Coder 2.40](https://coder.com/docs/user-guides/workspace-dotfiles) · [Ona dotfiles](https://ona.com/docs/ona/configuration/dotfiles/overview) · [Ona prebuilds](https://ona.com/docs/ona/projects/prebuilds) · [Dev container reference](https://containers.dev/implementors/json_reference/)
- Toolchains: [mise version files](https://github.com/jdx/mise/blob/main/docs/dev-tools/versions.md) and [trust](https://github.com/jdx/mise/blob/main/docs/cli/trust.md) (2026.12.7) · [devenv](https://devenv.sh/) (2.4.0) · [Devbox](https://github.com/jetify-com/devbox) (0.23.0) · [nix-direnv](https://github.com/nix-community/nix-direnv) (3.2.0) · [Home Manager standalone](https://github.com/nix-community/home-manager/blob/master/docs/manual/installation/standalone.md)
- Nix in containers: [Nix installer](https://github.com/NixOS/nix-installer) (2.35.4) · [local overlay store](https://github.com/NixOS/nix/blob/master/src/libstore/local-overlay-store.md) · [sharing a host store with Incus](https://discourse.nixos.org/t/inx-container-run-nixos-container-on-nixos-host-with-shared-nix-store-using-incus/79759) (Aug 2026)
- Incus (7.0.2 here): [ZFS driver](https://github.com/lxc/incus/blob/main/doc/reference/storage_zfs.md) · [project restriction defaults](https://github.com/lxc/incus/blob/main/internal/server/project/permissions.go) · [image list](https://images.linuxcontainers.org/)
- This PC: Nix 2.34.9; timings with `nix develop -c true` and a temporary empty store (since deleted).
