# NixOS module: the Turnout Code Hub as a system service. `nixosModules.hub`.
# Secrets (TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN, TURNOUT_SECRET_KEY, GITHUB_TOKEN) go in `environmentFile`,
# a file outside the Nix store (systemd reads it as root before dropping to the service user).
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.turnout-hub;
  inherit (lib) mkOption mkEnableOption mkIf types;
  dataDir = "/var/lib/${cfg.stateDirectory}";
in
{
  options.services.turnout-hub = {
    enable = mkEnableOption "the Turnout Code Hub (control plane for coding agents)";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-hub;
      defaultText = lib.literalExpression "turnout.packages.\${system}.turnout-hub";
      description = "The Hub package (it bundles the web UI).";
    };

    listenAddress = mkOption {
      type = types.str;
      default = "127.0.0.1";
      example = "0.0.0.0";
      description = ''
        Address the HTTP/WS API listens on. Keep it on loopback behind a reverse proxy that terminates TLS,
        or set `0.0.0.0` for a LAN.
      '';
    };

    port = mkOption {
      type = types.port;
      default = 7878;
      description = "TCP port of the HTTP/WS API and the web UI.";
    };

    irohPort = mkOption {
      type = types.port;
      default = 7879;
      description = ''
        UDP port (IPv4 and IPv6) nodes dial the Hub on over iroh/QUIC. Fixed so it can be opened in a firewall
        (the Hub's own default is a random port per start).
      '';
    };

    openFirewall = mkOption {
      type = types.bool;
      default = false;
      description = "Open the HTTP port (TCP) and the iroh port (UDP) in the firewall.";
    };

    stateDirectory = mkOption {
      type = types.strMatching "[a-zA-Z0-9_-]+";
      default = "turnout";
      description = ''
        Name of the systemd StateDirectory, so the data lives in `/var/lib/<name>`: the database, the bare Git
        mirrors, the BLAKE3 vault and the Hub's keys. Back this folder up.
      '';
    };

    user = mkOption {
      type = types.str;
      default = "turnout-hub";
      description = "User the Hub runs as (created here).";
    };

    group = mkOption {
      type = types.str;
      default = "turnout-hub";
      description = "Group the Hub runs as (created here).";
    };

    previewDomain = mkOption {
      type = types.str;
      default = "turnout.local";
      example = "preview.example.com";
      description = ''
        Domain for chat previews (`<port>-<branch>.<project>.<domain>`). Needs wildcard DNS to this machine;
        `*.localhost:<port>` always works on the machine itself. Also changeable in Settings -> Hub.
      '';
    };

    corsOrigins = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [ "https://turnout.example.com" ];
      description = "Extra origins allowed to call the API from a browser (the desktop app's origins are always allowed).";
    };

    originPollSeconds = mkOption {
      type = types.ints.positive;
      default = 45;
      description = "How often origins, pull requests and CI are checked.";
    };

    adminUser = mkOption {
      type = types.str;
      default = "admin";
      description = "Login name. The password is TURNOUT_ADMIN_PASSWORD in `environmentFile`.";
    };

    guestUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "http://10.0.0.1:7878";
      description = "Address sandboxes (Incus, Proxmox, Firecracker, containers) reach the Hub at, when not the listen address.";
    };

    environmentFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = "/run/secrets/turnout-hub.env";
      description = ''
        File with `KEY=value` lines, kept out of the Nix store: `TURNOUT_ADMIN_PASSWORD`, `TURNOUT_API_TOKEN`,
        `TURNOUT_SECRET_KEY` (32-byte hex, `openssl rand -hex 32`; seals every stored secret, so keep it with
        the data), and optionally `GITHUB_TOKEN`.
      '';
    };

    extraEnvironment = mkOption {
      type = types.attrsOf types.str;
      default = { };
      example = {
        RUST_LOG = "info";
      };
      description = "More environment variables (not secrets: these end up in the Nix store).";
    };

    extraPackages = mkOption {
      type = types.listOf types.package;
      default = [ ];
      description = "More programs on the Hub's PATH.";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.environmentFile != null;
        message = "services.turnout-hub.environmentFile must point at a file with TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN and TURNOUT_SECRET_KEY.";
      }
    ];

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      home = dataDir;
      description = "Turnout Code Hub";
    };
    users.groups.${cfg.group} = { };

    networking.firewall = mkIf cfg.openFirewall {
      allowedTCPPorts = [ cfg.port ];
      allowedUDPPorts = [ cfg.irohPort ];
    };

    systemd.services.turnout-hub = {
      description = "Turnout Code Hub";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];

      environment = {
        TURNOUT_HUB_HTTP_ADDR = "${cfg.listenAddress}:${toString cfg.port}";
        TURNOUT_HUB_DATA_DIR = dataDir;
        TURNOUT_HUB_IROH_PORT = toString cfg.irohPort;
        TURNOUT_PREVIEW_DOMAIN = cfg.previewDomain;
        TURNOUT_ORIGIN_POLL_SECS = toString cfg.originPollSeconds;
        TURNOUT_ADMIN_USER = cfg.adminUser;
        # git needs a home for its config; nothing else is writable.
        HOME = dataDir;
      }
      // lib.optionalAttrs (cfg.corsOrigins != [ ]) {
        TURNOUT_CORS_ORIGINS = lib.concatStringsSep "," cfg.corsOrigins;
      }
      // lib.optionalAttrs (cfg.guestUrl != null) { TURNOUT_HUB_GUEST_URL = cfg.guestUrl; }
      // cfg.extraEnvironment;

      path = cfg.extraPackages;

      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        EnvironmentFile = cfg.environmentFile;
        User = cfg.user;
        Group = cfg.group;
        StateDirectory = cfg.stateDirectory;
        StateDirectoryMode = "0700";
        WorkingDirectory = dataDir;

        # Graceful stop: SIGTERM, the HTTP server drains for up to 5 s, then iroh and the database close.
        KillSignal = "SIGTERM";
        TimeoutStopSec = 20;
        Restart = "on-failure";
        RestartSec = 3;

        # Hardening. The Hub runs git and talks to the network; it needs no devices, home folders or privileges.
        NoNewPrivileges = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectSystem = "strict";
        ProtectHome = true; # a local-folder project must live outside /home, or relax this
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RemoveIPC = true;
        SystemCallArchitectures = "native";
        # iroh reads the network interfaces over netlink.
        RestrictAddressFamilies = [
          "AF_UNIX"
          "AF_INET"
          "AF_INET6"
          "AF_NETLINK"
        ];
        CapabilityBoundingSet = "";
        UMask = "0077";
      };
    };
  };
}
