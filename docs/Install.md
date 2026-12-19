# Installing Turnout Code

There are no releases: everything is built from this repository's `main` (the flake's own source, or the checkout the container is
built from). Replace `github:you/TurnoutCode` below with where you host it, or use a path (`path:/home/you/code/TurnoutCode`).

What runs where: one **Hub** (a server: state, Git mirrors, web UI), and a **node daemon** (`turnoutd`) on every computer that runs
chats. The **desktop app** embeds a daemon and also works without the Hub.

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
# GITHUB_TOKEN=...
```

Keep `TURNOUT_SECRET_KEY` with the data: it seals every stored secret. Data lives in `/var/lib/turnout` (database, Git mirrors, vault,
keys): back it up. The service runs as user `turnout-hub` with `ProtectSystem=strict`, `ProtectHome` and no capabilities. A project
made from a local folder under `/home` needs `systemd.services.turnout-hub.serviceConfig.ProtectHome = lib.mkForce false` and a
readable folder. Check: `curl http://127.0.0.1:7878/api/v1/health`. Then open the address in a browser or the desktop app.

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
    runner = true;                   # run chats here
    executor = false;                # no Firecracker sandboxes here
    isolateNetwork = false;          # a network per chat (bubblewrap + passt)
    extraPackages = [ pkgs.claude-code pkgs.nodejs ];   # agent CLIs and tools the chats use
    environmentFile = "%h/.config/turnout/daemon.env";  # TURNOUT_API_TOKEN=... (auto-enrol)
  };
};
```

The first time, the daemon joins the Hub with `TURNOUT_API_TOKEN` (or a one-time `TURNOUT_JOIN_TOKEN`), both from
`environmentFile`. After that `node.key` in `~/.local/state/turnout` is enough. The desktop app attaches to the running daemon: with the service on and `daemon.autostart`, the module sets
`TURNOUT_DESKTOP_NODE=external` for the session (values `auto` | `external` | `off`; `~/.config/turnout/desktop.json` wins), because an
app that started its own node first would make the service exit with "another turnoutd already using". `programs.turnout-desktop.autostart
= true` adds the app's own login entry (`turnout-desktop --autostart`).
`settings.json` (Settings -> This computer) wins over the options for folders and the browser.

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
cp .env.example hub.env            # keep only TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN, TURNOUT_SECRET_KEY, GITHUB_TOKEN
podman run -d --name turnout-hub --env-file hub.env \
  -p 7878:7878 -p 7879:7879/udp -v turnout-data:/var/lib/turnout \
  localhost/turnout-hub:latest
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
