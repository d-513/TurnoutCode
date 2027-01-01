# NixOS module: the Turnout Code Hub as a system service. `nixosModules.hub`.
# The options below and `settings` become the Hub's hub.toml (TURNOUT_HUB_CONFIG, docs/CONFIG.md); variables
# (`environmentFile`, `extraEnvironment`) win over it. Secrets (TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN,
# TURNOUT_SECRET_KEY, TURNOUT_OIDC_CLIENT_SECRET, TURNOUT_GITHUB_TOKEN) go in `environmentFile`, a file outside the Nix store (systemd reads it as
# root before dropping to the service user).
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
  toml = pkgs.formats.toml { };
  forbiddenSettings = [
    "secret_key"
    "admin_password"
    "api_token"
    "oidc_client_secret"
    "github_token"
  ];
  forbiddenEnv = [
    "TURNOUT_SECRET_KEY"
    "TURNOUT_ADMIN_PASSWORD"
    "TURNOUT_API_TOKEN"
    "TURNOUT_OIDC_CLIENT_SECRET"
    "TURNOUT_GITHUB_TOKEN"
  ];
  leakedSettings = builtins.filter (k: builtins.hasAttr k cfg.settings) forbiddenSettings;
  leakedEnv = builtins.filter (k: builtins.hasAttr k cfg.extraEnvironment) forbiddenEnv;
  hubToml = toml.generate "hub.toml" (
    {
      hub_http_addr = "${cfg.listenAddress}:${toString cfg.port}";
      hub_data_dir = dataDir;
      hub_iroh_port = cfg.irohPort;
      preview_domain = cfg.previewDomain;
      origin_poll_secs = cfg.originPollSeconds;
      admin_user = cfg.adminUser;
      allow_ui_config_edit = cfg.allowUiConfigEdit;
    }
    // lib.optionalAttrs (cfg.corsOrigins != [ ]) { cors_origins = cfg.corsOrigins; }
    // lib.optionalAttrs (cfg.irohAdvertiseAddrs != [ ]) {
      hub_iroh_advertise_addrs = cfg.irohAdvertiseAddrs;
    }
    // lib.optionalAttrs (cfg.guestUrl != null) { hub_guest_url = cfg.guestUrl; }
    // lib.optionalAttrs (cfg.guestDaemonDir != null) { guest_daemon_dir = cfg.guestDaemonDir; }
    // lib.optionalAttrs (cfg.sandboxDefaultOciImage != null) {
      sandbox_default_oci_image = cfg.sandboxDefaultOciImage;
    }
    // lib.optionalAttrs (cfg.sandboxDefaultIncusVmImage != null) {
      sandbox_default_incus_vm_image = cfg.sandboxDefaultIncusVmImage;
    }
    // lib.optionalAttrs (cfg.sandboxDefaultIncusContainerImage != null) {
      sandbox_default_incus_container_image = cfg.sandboxDefaultIncusContainerImage;
    }
    // lib.optionalAttrs (cfg.sandboxDefaultIncusCloudInit != null) {
      sandbox_default_incus_cloud_init = cfg.sandboxDefaultIncusCloudInit;
    }
    // lib.optionalAttrs (cfg.sandboxDefaultTartImage != null) {
      sandbox_default_tart_image = cfg.sandboxDefaultTartImage;
    }
    // lib.optionalAttrs (cfg.oidc.issuer != null) (
      {
        oidc_issuer = cfg.oidc.issuer;
        oidc_scopes = cfg.oidc.scopes;
        oidc_provider_name = cfg.oidc.providerName;
        oidc_auto_provision = cfg.oidc.autoProvision;
      }
      // lib.optionalAttrs (cfg.oidc.clientId != null) { oidc_client_id = cfg.oidc.clientId; }
      // lib.optionalAttrs (cfg.oidc.redirectUrl != null) { oidc_redirect_url = cfg.oidc.redirectUrl; }
      // lib.optionalAttrs (cfg.oidc.adminEmails != [ ]) { oidc_admin_emails = cfg.oidc.adminEmails; }
      // lib.optionalAttrs (cfg.oidc.adminGroups != [ ]) { oidc_admin_groups = cfg.oidc.adminGroups; }
      // lib.optionalAttrs (cfg.oidc.allowedEmails != [ ]) { oidc_allowed_emails = cfg.oidc.allowedEmails; }
      // lib.optionalAttrs (cfg.oidc.allowedDomains != [ ]) { oidc_allowed_domains = cfg.oidc.allowedDomains; }
      // lib.optionalAttrs (cfg.oidc.allowedGroups != [ ]) { oidc_allowed_groups = cfg.oidc.allowedGroups; }
    )
    // lib.optionalAttrs cfg.disablePasswordLogin { disable_password_login = true; }
    // cfg.settings
  );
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

    irohAdvertiseAddrs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [ "192.168.1.10:7879" ];
      description = ''
        Extra `IP:port` UDP addresses advertised in `GET /api/v1/health` ahead of bound sockets,
        so LAN nodes dial this host directly even behind NAT or container networking.
      '';
    };

    openFirewall = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Open the HTTP port (TCP) and the iroh port (UDP) globally in the firewall. Prefer
        `firewallInterfaces` when only LAN, Tailscale, or `incusbr*` bridges should reach HTTP `:7878`.
      '';
    };

    firewallInterfaces = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [
        "incusbr0"
        "incusbr-1000"
        "tailscale0"
      ];
      description = ''
        Network interfaces on which to open `port` (TCP) and `irohPort` (UDP) without exposing
        unencrypted HTTP on public interfaces.
      '';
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

    extraGroups = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [
        "incus-admin"
        "podman"
      ];
      description = ''
        Supplementary groups for the Hub service user (for example `incus-admin` or `incus` to talk
        to a local Incus socket directly instead of routing through a `turnoutd` node).
      '';
    };

    allowLocalProjects = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Relax `ProtectHome = true` so the Hub can read local-folder Git repos or user sockets under `/home`.
      '';
    };

    previewDomain = mkOption {
      type = types.str;
      default = "localhost";
      example = "turnout.example.com";
      description = ''
        Domain for chat previews (`<port>-<branch>.<project>.<domain>`). Use the same domain as the Hub
        (e.g. `turnout.example.com`) with wildcard DNS + TLS so the Hub's session cookie authenticates
        previews automatically. `*.localhost:<port>` always works locally.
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
      description = "Bootstrap admin username. The password is TURNOUT_ADMIN_PASSWORD in `environmentFile`.";
    };

    allowUiConfigEdit = mkOption {
      type = types.bool;
      default = true;
      description = ''
        Allow administrators to edit global Hub settings from the UI (`PATCH /api/v1/settings`).
        Set to `false` to keep Hub configuration strictly declarative via NixOS / `hub.toml` / env vars.
      '';
    };

    disablePasswordLogin = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Disable username/password login (requires `oidc.issuer` and `oidc.clientId`).
      '';
    };

    oidc = {
      issuer = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "https://idp.example.com";
        description = ''
          OIDC issuer URL. When set (along with `oidc.clientId`), enables OIDC SSO login. Put
          `TURNOUT_OIDC_CLIENT_SECRET` in `environmentFile` (never in the Nix store).
        '';
      };
      clientId = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "turnout";
        description = "OIDC client ID.";
      };
      redirectUrl = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "https://turnout.example.com/api/v1/auth/oidc/callback";
        description = "Optional explicit OIDC callback URL (auto-derived from request headers when null).";
      };
      scopes = mkOption {
        type = types.str;
        default = "openid profile email";
        description = "Space-separated OIDC scopes requested during login.";
      };
      providerName = mkOption {
        type = types.str;
        default = "SSO";
        description = "Display name for the OIDC sign-in button.";
      };
      autoProvision = mkOption {
        type = types.bool;
        default = true;
        description = "Automatically create Turnout users on first OIDC login.";
      };
      adminEmails = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Verified OIDC emails promoted to Hub administrators.";
      };
      adminGroups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "OIDC `groups` claim values promoted to Hub administrators.";
      };
      allowedEmails = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Optional allowlist of verified emails permitted to sign in via OIDC.";
      };
      allowedDomains = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Optional allowlist of verified email domains permitted to sign in via OIDC.";
      };
      allowedGroups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Optional allowlist of OIDC groups permitted to sign in.";
      };
    };

    guestUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "http://10.0.0.1:7878";
      description = "Address sandboxes (Incus, Docker/Podman, Tart) reach the Hub at, when not the listen address.";
    };

    guestDaemonDir = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/srv/turnoutd";
      description = ''
        Directory holding pre-built `turnoutd` binaries for sandbox guests (`<dir>/<arch>/turnoutd` or
        `<dir>/turnoutd-<arch>` for `x86_64`, `aarch64`), written to `hub.toml` as `guest_daemon_dir`.
      '';
    };

    sandboxDefaultOciImage = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "registry.fedoraproject.org/fedora:45";
      description = ''
        Default OCI image for Podman/Docker containers and krun/kata microVMs
        (`sandbox_default_oci_image` / `TURNOUT_SANDBOX_DEFAULT_OCI_IMAGE`).
        Null: `registry.fedoraproject.org/fedora:45`.
      '';
    };

    sandboxDefaultIncusVmImage = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "images:fedora/45/cloud";
      description = ''
        Default Incus VM image (`sandbox_default_incus_vm_image` / `TURNOUT_SANDBOX_DEFAULT_INCUS_VM_IMAGE`).
        Null: `images:fedora/45/cloud`.
      '';
    };

    sandboxDefaultIncusContainerImage = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "images:fedora/45/cloud";
      description = ''
        Default Incus container image (`sandbox_default_incus_container_image` /
        `TURNOUT_SANDBOX_DEFAULT_INCUS_CONTAINER_IMAGE`). Accepts Incus aliases or OCI refs.
        Null: `images:fedora/45/cloud`.
      '';
    };

    sandboxDefaultIncusCloudInit = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "#cloud-config\npackages:\n  - git\n  - ripgrep\n";
      description = ''
        Default `cloud-init.user-data` passed to newly provisioned Incus sandboxes
        (`sandbox_default_incus_cloud_init` / `TURNOUT_SANDBOX_DEFAULT_INCUS_CLOUD_INIT`).
        Per-backend settings and `.turnout.toml` `[sandbox.incus] cloud_init` override this.
      '';
    };

    sandboxDefaultTartImage = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "ghcr.io/cirruslabs/macos-sequoia-base:latest";
      description = ''
        Default Tart macOS VM base image (`sandbox_default_tart_image` / `TURNOUT_SANDBOX_DEFAULT_TART_IMAGE`).
        Null: `ghcr.io/cirruslabs/macos-sequoia-base:latest`.
      '';
    };

    settings = mkOption {
      type = toml.type;
      default = { };
      example = {
        default_branch = "main";
      };
      description = ''
        More hub.toml options (docs/CONFIG.md), on top of the ones above. Not secrets: they end up in the Nix
        store.
      '';
    };

    environmentFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/run/secrets/turnout-hub.env";
      description = ''
        Path to a `KEY=value` file kept out of `/nix/store`: `TURNOUT_ADMIN_PASSWORD`, `TURNOUT_API_TOKEN`,
        `TURNOUT_SECRET_KEY` (32-byte hex, `openssl rand -hex 32`; seals every stored secret, so keep it with
        the data), and optionally `TURNOUT_OIDC_CLIENT_SECRET` / `TURNOUT_GITHUB_TOKEN`.
      '';
    };

    extraEnvironment = mkOption {
      type = types.attrsOf types.str;
      default = { };
      example = {
        RUST_LOG = "info";
      };
      description = "More environment variables; they win over hub.toml (not secrets: these end up in the Nix store).";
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
      {
        assertion = leakedSettings == [ ];
        message = "services.turnout-hub.settings must not contain secrets (${lib.concatStringsSep ", " leakedSettings}); put them in services.turnout-hub.environmentFile so they stay out of the world-readable /nix/store.";
      }
      {
        assertion = leakedEnv == [ ];
        message = "services.turnout-hub.extraEnvironment must not contain secrets (${lib.concatStringsSep ", " leakedEnv}); put them in services.turnout-hub.environmentFile so they stay out of the world-readable /nix/store.";
      }
    ];

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      extraGroups = cfg.extraGroups;
      home = dataDir;
      description = "Turnout Code Hub";
    };
    users.groups.${cfg.group} = { };

    networking.firewall = lib.mkMerge [
      (mkIf cfg.openFirewall {
        allowedTCPPorts = [ cfg.port ];
        allowedUDPPorts = [ cfg.irohPort ];
      })
      (mkIf (cfg.firewallInterfaces != [ ]) {
        interfaces = lib.genAttrs cfg.firewallInterfaces (_: {
          allowedTCPPorts = [ cfg.port ];
          allowedUDPPorts = [ cfg.irohPort ];
        });
      })
    ];

    systemd.services.turnout-hub = {
      description = "Turnout Code Hub";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];

      environment = {
        TURNOUT_HUB_CONFIG = "${hubToml}";
        TURNOUT_NO_DOTENV = "1";
        RUST_LOG = "info";
        # git needs a home for its config; nothing else is writable.
        HOME = dataDir;
      }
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
        ProtectHome = !cfg.allowLocalProjects;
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
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
          "~@resources"
          "~@mount"
          "~@raw-io"
          "~@reboot"
          "~@swap"
          "~@module"
          "~@debug"
          "~@obsolete"
          "~@cpu-emulation"
        ];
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
