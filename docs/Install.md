# Installing Turnout Code

There are no releases: everything is built from this repository's `main` (the flake's own source, or the checkout the container is
built from). Replace `github:you/TurnoutCode` below with where you host it, or use a path (`path:/home/you/code/TurnoutCode`).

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
until the Hub welcomes the computer, then writes down only what a later start needs: the Hub's address in `~/.config/turnout/settings.json`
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
  enable = true;                     # app, .desktop entry, icons, `turnout` CLI
  daemon = {
    enable = true;                   # systemd user service `turnoutd` for every user
    autostart = true;                # start at login; false = `systemctl --user start turnoutd`
    hubUrl = "https://turnout.example.com";
    nodeName = "laptop";
    codeRoot = "~/code";
    runChats = true;                 # run chats here
    hostSandboxes = false;           # no built-in sandboxes (Firecracker, containers) here
    isolateNetwork = false;          # a network per chat (bubblewrap + passt)
    extraPackages = [ pkgs.claude-code pkgs.nodejs ];   # agent CLIs and tools the chats use
    # Language servers for the Code page (this daemon and the app's own). Default: the packages' set
    # (rust-analyzer, TypeScript, pyright, gopls, nil, JSON/CSS/HTML, YAML, TOML, bash, lua, zls). A server in a
    # repo's Nix environment or on PATH wins. [ ] = none.
    languageServers = turnout.packages.${pkgs.system}.turnout-language-servers.servers ++ [ pkgs.clang-tools ];
    environmentFile = "%h/.config/turnout/daemon.env";  # TURNOUT_API_TOKEN=... (auto-enrol)
    settings = { fc_vcpus = 4; };    # any other node option (CONFIG.md), as a node.toml
  };
};
```

The first time, the daemon joins the Hub with `TURNOUT_API_TOKEN` (or a one-time `TURNOUT_JOIN_TOKEN`), both from
`environmentFile` (or run `turnoutd join <hub-url> --join-token …` once: the module's unit is left alone and the settings are saved). After that `node.key` in `~/.local/state/turnout` is enough. The desktop app attaches to the running daemon: with the service on and `daemon.autostart`, the module sets
`TURNOUT_DESKTOP_NODE=external` for the session (values `auto` | `external` | `off`; `~/.config/turnout/desktop.json` wins), because an
app that started its own node first would make the service exit with "another turnoutd already using". `programs.turnout-desktop.autostart
= true` adds the app's own login entry (`turnout-desktop --autostart`).
`settings.json` (Settings -> This computer) wins over the module's options for what it holds (name, folders, roles, browser).

## home-manager

```nix
imports = [ inputs.turnout.homeManagerModules.desktop ];
programs.turnout-desktop = { enable = true; daemon = { hubUrl = "https://turnout.example.com"; }; };
```

Same options as the NixOS module; it installs into the user profile and writes `~/.config/systemd/user/turnoutd.service`.

## Without a module

`nix run github:you/TurnoutCode#turnout-hub`, `#turnoutd`, `#turnout` (CLI), `#turnout-desktop`. A node daemon's own PATH decides which
agent CLIs it finds. The Hub gives sandboxes the `turnoutd` that sits next to it; that one is built for NixOS, so a sandbox without
Nix needs `TURNOUT_GUEST_DAEMON_DIR` pointed at a generic Linux build.

## Container (podman or docker)

```
make container                     # builds localhost/turnout-hub:latest from the Containerfile
# hub.env: TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN, TURNOUT_SECRET_KEY (and TURNOUT_GITHUB_TOKEN)
podman run -d --name turnout-hub --env-file hub.env \
  -p 7878:7878 -p 7879:7879/udp -v turnout-data:/var/lib/turnout \
  localhost/turnout-hub:latest       # other options: -v ./hub.toml:/etc/turnout/hub.toml:ro, or more TURNOUT_* variables
curl http://127.0.0.1:7878/api/v1/health
```

or `podman-compose up -d` with `compose.yaml`. The image runs as uid 10001 under `tini`, stops on SIGTERM, keeps everything in the
`/var/lib/turnout` volume and has a health check. Rootless podman: the volume is owned by the container user automatically; for a bind
mount use `:U`. Nodes reach the Hub's iroh UDP port directly on a LAN; with only the TCP port forwarded they go through a relay.

Instead of building it: `.github/workflows/container.yml` builds the same image with podman for every push and pull request, starts it
once and checks `/health`, and from `main` pushes it to `ghcr.io/<owner>/turnout-hub` (`latest` and the short commit, amd64 + arm64).
Use that name in place of `localhost/turnout-hub:latest` (`podman login ghcr.io` first while the package is private).

## From source

`make setup`, then `make dev` (Hub + web) and `make app` (Hub + desktop). See AGENTS.md section 4.
