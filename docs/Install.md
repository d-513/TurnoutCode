# Installing Turnout Code

Turnout Code ships rolling releases from `main` (GitHub Releases with a macOS Apple Silicon DMG + Homebrew Cask `d-513/tap/turnout-code`, standalone Linux `amd64`/`arm64` binaries & Hub tarballs, multi-arch GHCR containers, and the NixOS/home-manager flake). Replace `github:d-513/TurnoutCode` below if you use a fork or local checkout (`path:/home/you/code/TurnoutCode`).

What runs where: one **Hub** (a server: state, Git mirrors, web UI), and a **node daemon** (`turnoutd`) on every computer that runs
chats. The **desktop app** embeds a daemon and also works without the Hub. Every option, where its files live and which setting wins:
[`CONFIG.md`](CONFIG.md).

## NixOS: the Hub

```nix
# flake.nix of your system
inputs.turnout.url = "github:you/TurnoutCode";

# configuration
imports = [ inputs.turnout.nixosModules.hub ];
services.turnout-hub = {
  enable = true;
  listenAddress = "127.0.0.1";   # behind a TLS reverse proxy; "0.0.0.0" for a LAN
  port = 7878;
  irohPort = 7879;               # UDP, nodes dial this
  openFirewall = true;           # TCP 7878 + UDP 7879
  previewDomain = "preview.example.com";
  environmentFile = "/run/secrets/turnout-hub.env";   # not in the Nix store
};
```

`environmentFile` holds the secrets (`KEY=value` lines):

```
TURNOUT_ADMIN_PASSWORD=...
TURNOUT_API_TOKEN=...
TURNOUT_SECRET_KEY=<openssl rand -hex 32>
# TURNOUT_GITHUB_TOKEN=...
```

The module writes the other options into a `hub.toml` (`TURNOUT_HUB_CONFIG`); `settings = { … }` adds any option of
[`CONFIG.md`](CONFIG.md). Keep `TURNOUT_SECRET_KEY` with the data: it seals every stored secret. Data lives in `/var/lib/turnout`
(database, Git mirrors, vault, keys): back it up. The service runs as user `turnout-hub` with `ProtectSystem=strict`, `ProtectHome` and no capabilities. A project
made from a local folder under `/home` needs `systemd.services.turnout-hub.serviceConfig.ProtectHome = lib.mkForce false` and a
readable folder. Check: `curl http://127.0.0.1:7878/api/v1/health`. Then open the address in a browser or the desktop app.

## Adding a computer: `turnoutd join`

On any computer that should run chats, with `turnoutd` on its PATH (`nix run github:you/TurnoutCode#turnoutd -- join …`, or install the
package):

```
turnoutd join https://turnout.example.com --join-token <token>  # the Hub's Nodes page, Add computer, shows this line
turnoutd status                                               # registered? running? which Hub? connected?
turnoutd leave                                                # stop the background service and remove it
turnoutd leave --forget                                       # also drop the Hub and this computer's identity
turnoutd run                                                  # in the foreground (what the service runs; plain `turnoutd` is the same)
```

`join` reaches the Hub, connects once with the one-time token (or with `--api-token` / `TURNOUT_API_TOKEN`, which makes the token itself)
until the Hub welcomes the computer, then writes down only what a later start needs: the Hub's address in `~/.config/turnout/node.toml`
(and `--node-name`, `--run-chats off`, `--host-sandboxes off` there), the node's identity in `~/.local/state/turnout/node.key`. **No token is stored.**
It then registers `turnoutd run` as a background service of your user and starts it: a systemd user unit
(`~/.config/systemd/user/turnoutd.service`, `systemctl --user enable` + `restart`) on Linux, a LaunchAgent
(`~/Library/LaunchAgents/dev.turnout.node.plist`) on macOS, pointing at this binary (a Nix profile path rather than a store path, so it
survives updates) with the `PATH` of the shell you joined from, so the agent CLIs there are found. Run `join` again after installing
an agent to refresh it. Logs: `journalctl --user -u turnoutd -f` (macOS: `<state>/turnoutd.log`). To keep it running after you log out:
`loginctl enable-linger $USER`. Join again any time (no token needed for a computer the Hub knows); `--no-service` saves the settings and
registers nothing.

**NixOS and home-manager users with the modules below:** a `turnoutd.service` that `join` didn't write (a module's, a package's) is never
touched. `join` saves the settings and says so; `systemctl --user restart turnoutd` applies them. `status` and `leave` say the same.

**The desktop app** uses this service: it is the `external` node the app attaches to (Settings -> This computer: "Only use the
background service"; `auto`, the default, uses the service when it runs and otherwise runs the node inside the app). The app doesn't
register anything itself.

## NixOS: the desktop app and the node daemon

```nix
imports = [ inputs.turnout.nixosModules.desktop ];
programs.turnout-desktop = {
  enable = true;                     # app, .desktop entry, icons, `turnout` CLI & interactive TUI
  daemon = {
    enable = true;                   # systemd user service `turnoutd` for every user
    autostart = true;                # start at login; false = `systemctl --user start turnoutd`
    hubUrl = "https://turnout.example.com";
    nodeName = "laptop";
    codeRoot = "~/code";
    runChats = true;                 # run chats here
    hostSandboxes = false;           # no built-in sandboxes (containers, krun/kata microVMs) here
    isolateNetwork = false;          # a network per chat (bubblewrap + passt)
    extraPackages = [ pkgs.claude-code pkgs.nodejs ];   # agent CLIs and tools the chats use
    # Language servers for the Code page (this daemon and the app's own). Default: the packages' set
    # (rust-analyzer, TypeScript, pyright, gopls, nil, JSON/CSS/HTML, YAML, TOML, bash, lua, zls). A server in a
    # repo's Nix environment or on PATH wins. [ ] = none.
    languageServers = turnout.packages.${pkgs.system}.turnout-language-servers.servers ++ [ pkgs.clang-tools ];
    environmentFile = "%h/.config/turnout/daemon.env";  # TURNOUT_API_TOKEN=... (auto-enrol)
    settings = { oci_cpus = 4; };    # any other node option (CONFIG.md), as a node.toml
  };
};
```

The first time, the daemon joins the Hub with `TURNOUT_API_TOKEN` (or a one-time `TURNOUT_JOIN_TOKEN`), both from
`environmentFile` (or run `turnoutd join <hub-url> --join-token …` once: the module's unit is left alone and the settings are saved). After that `node.key` in `~/.local/state/turnout` is enough. The desktop app attaches to the running daemon: with the service on and `daemon.autostart`, the module sets
`TURNOUT_DESKTOP_NODE=external` for the session (values `auto` | `external` | `off`; `~/.config/turnout/desktop.json` wins), because an
app that started its own node first would make the service exit with "another turnoutd already using". `programs.turnout-desktop.autostart
= true` adds the app's own login entry (`turnout-desktop --autostart`).
`node.toml` (edited via `Settings → This computer` or `Nodes → Configure node.toml…`) holds UI edits below any option pinned by the module via `TURNOUT_*` environment variables (`ENV / CLI > node.toml > default`; set `allowUiConfigEdit = false` to lock UI edits completely).

## NixOS: headless node (`nixosModules.node`)

For Linux servers, build boxes, or sandbox hosts without a desktop environment, use `inputs.turnout.nixosModules.node` to run `turnoutd` as a managed system service (`services.turnoutd`):

```nix
imports = [ inputs.turnout.nixosModules.node ];
services.turnoutd = {
  enable = true;
  hubUrl = "https://turnout.example.com";
  nodeName = "build-box";
  runChats = true;
  hostSandboxes = true;
  extraPackages = [ pkgs.claude-code pkgs.nodejs ];
  environmentFile = "/run/secrets/turnout-node.env";  # TURNOUT_API_TOKEN for first join
};
```

## home-manager

```nix
imports = [ inputs.turnout.homeManagerModules.desktop ];
programs.turnout-desktop = { enable = true; daemon = { hubUrl = "https://turnout.example.com"; }; };
```

Same options as the NixOS module; it installs into the user profile and writes `~/.config/systemd/user/turnoutd.service`.

## Without a module

`nix run github:you/TurnoutCode#turnout-hub`, `#turnoutd`, `#turnout` (CLI & interactive TUI — run `turnout` in a terminal or `turnout tui`), `#turnout-desktop`. A node daemon's own PATH decides which
agent CLIs it finds. The Hub gives sandboxes the `turnoutd` that sits next to it; that one is built for NixOS, so a sandbox without
Nix needs `TURNOUT_GUEST_DAEMON_DIR` pointed at a generic Linux build.

## Rolling releases (macOS Homebrew Cask & Linux binaries)

Unified rolling builds from `main` are published by `.github/workflows/release.yml` as versioned GitHub Releases (`rolling-<version>`, pruning past the latest 10) with `SHA256SUMS.txt`:

- **Linux (`amd64` & `arm64`):** standalone `turnoutd-linux-<arch>` (also directly usable as the generic Linux guest binary for a NixOS Hub's `TURNOUT_GUEST_DAEMON_DIR`), `turnout-linux-<arch>` CLI & interactive TUI, and `turnout-hub-linux-<arch>.tar.gz` (`turnout-hub` + `turnoutd` + web UI).
- **macOS Apple Silicon (`arm64`, macOS 13+):** `TurnoutCode-<version>-arm64.dmg` (bundling `turnout-desktop`, `turnoutd`, and `turnout` CLI/TUI), standalone `turnout-darwin-arm64` CLI & TUI, plus automatic updates to a Homebrew tap repository (`<owner>/homebrew-tap` by default):

```sh
brew tap d-513/tap
brew install --cask turnout-code
```

With declarative `nix-darwin`:

```nix
homebrew.taps = [ "d-513/tap" ];
homebrew.casks = [ "d-513/tap/turnout-code" ];
```

What it installs and how collisions are avoided:
- **`/Applications/Turnout Code.app`** bundles `turnout-desktop` (with the web UI embedded), `turnoutd`, and `turnout` (CLI & interactive TUI) together inside `Contents/MacOS/` from the same commit (`TURNOUT_COMMIT`), so the app, daemon, CLI/TUI, and Tart VM guest staging never drift out of sync.
- **No dependency collisions:** CI builds against Apple's system SDK only and verifies via `otool -L` that only `/System/Library/` and `/usr/lib/` are linked. The Cask links `turnout` (run `turnout` or `turnout tui` for the interactive TUI) and `turnoutd` onto `PATH` and declares no Homebrew formula dependencies (your Nix/Homebrew toolchain, agent CLIs, and language servers stay untouched). Standalone `turnout-darwin-arm64` and `turnout-linux-{amd64,arm64}` binaries are also attached to every release for headless/SSH machines without the desktop app.
- **GUI `PATH`:** launching `Turnout Code.app` from Finder/Spotlight/Dock hydrates `PATH` from your login shell (plus Nix, Homebrew, `~/.local/bin`, and `~/.cargo/bin`) so agent CLIs, `tart`, `podman`, and language servers are found automatically.
- **Upgrades:** every `main` build produces a monotonically ordered version (`0.1.0-<YYYYMMDD>.<run>-<sha>`) with a verified SHA-256, so plain `brew upgrade` (no `--greedy`) picks up new builds cleanly. Older rolling releases beyond the latest 10 are pruned automatically.

**One-time GitHub tap setup:**
1. Create a public tap repository (default `<owner>/homebrew-tap`, or set repo variable `HOMEBREW_TAP_REPO`).
2. Add a fine-grained PAT with **Contents: Read and write** on that tap repository as repository secret `HOMEBREW_TAP_TOKEN`.

**Optional Apple Developer ID signing & notarization:** by default CI ad-hoc signs the bundle and the Cask clears `com.apple.quarantine` in `postflight`. To enable Developer ID signing + notarization (which omits the quarantine `postflight`), add repository secrets:
- Signing: `APPLE_SIGNING_CERTIFICATE_P12` (base64 `.p12`), `APPLE_SIGNING_CERTIFICATE_PASSWORD`, and optionally `APPLE_SIGNING_IDENTITY`.
- Notarization: either App Store Connect API key (`APPLE_NOTARY_KEY_P8` base64, `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID`) or Apple ID (`APPLE_NOTARY_APPLE_ID`, `APPLE_NOTARY_PASSWORD`, `APPLE_NOTARY_TEAM_ID`).

**Local macOS bundle build:** `just macos-app` builds `dist/macos/Turnout Code.app` and `dist/macos/TurnoutCode-*.dmg` (inside a Nix shell on macOS where Nix's `libiconv` is linked, pass `just macos-app --allow-non-system-dylibs`).

## Containers (podman or docker)

```
just container                     # builds localhost/turnout-hub:latest (Containerfile --target hub)
just container-node                # builds localhost/turnout-node:latest (Containerfile --target node)
# hub.env: TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN, TURNOUT_SECRET_KEY (and TURNOUT_GITHUB_TOKEN)
podman run -d --name turnout-hub --env-file hub.env \
  -p 7878:7878 -p 7879:7879/udp -v turnout-data:/var/lib/turnout \
  localhost/turnout-hub:latest       # other options: -v ./hub.toml:/etc/turnout/hub.toml:ro, or more TURNOUT_* variables
curl http://127.0.0.1:7878/api/v1/health
```

or `podman-compose up -d` with `compose.yaml`. Both images run as uid 10001 under `tini`, stop on SIGTERM, and keep state in `/var/lib/turnout`. Rootless podman: the volume is owned by the container user automatically; for a bind mount use `:U`. Nodes reach the Hub's iroh UDP port directly on a LAN; with only the TCP port forwarded they go through a relay.

To plug a Docker/Podman/Incus server into the Hub as a route node (forwarding its socket to the Hub via `StreamHeader::Forward`, zero host-path mismatch):

```sh
docker run -d --name turnout-node --restart unless-stopped \
  -e TURNOUT_HUB_URL=https://turnout.example.com \
  -e TURNOUT_JOIN_TOKEN=<token> \
  --group-add $(stat -c '%g' /var/run/docker.sock) \
  -v turnout-node-data:/var/lib/turnout \
  -v /var/run/docker.sock:/var/run/docker.sock \
  ghcr.io/<owner>/turnout-node:latest run --run-chats off --host-sandboxes off
```

CI (`.github/workflows/container.yml`) builds and smoke-tests both `turnout-hub` and `turnout-node` with podman on every push/PR, and from `main` pushes multi-arch (`amd64` + `arm64`) images to `ghcr.io/<owner>/turnout-hub` and `ghcr.io/<owner>/turnout-node` (`latest` and the short commit).

## From source

`just setup`, then `just dev` (Hub + web) and `just app` (Hub + desktop). See AGENTS.md section 4.
