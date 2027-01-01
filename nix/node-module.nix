# NixOS module: the Turnout Code headless node daemon (`turnoutd`) as a system service. `nixosModules.node`.
# Intended for Linux servers, build boxes, and Incus/Podman hosts without any desktop/GTK/WebKitGTK dependency.
# Every option maps to a TURNOUT_* variable (docs/CONFIG.md); `settings` becomes a node.toml below them.
# Secrets (`TURNOUT_API_TOKEN`, `TURNOUT_JOIN_TOKEN`, `TURNOUT_TART_SSH_PASSWORD`) go in `environmentFile`,
# outside the Nix store (systemd reads it as root before dropping to the service user).
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.turnoutd;
  inherit (lib) mkOption mkEnableOption mkIf types;
  stateDir = "/var/lib/${cfg.stateDirectory}";
  toml = pkgs.formats.toml { };

  languageServerPath =
    if cfg.languageServers == [ ] then
      ""
    else
      "${self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-language-servers.env cfg.languageServers}/bin";

  forbiddenSettings = [
    "api_token"
    "join_token"
    "tart_ssh_password"
  ];
  forbiddenEnv = [
    "TURNOUT_API_TOKEN"
    "TURNOUT_JOIN_TOKEN"
    "TURNOUT_TART_SSH_PASSWORD"
  ];
  leakedSettings = builtins.filter (k: builtins.hasAttr k cfg.settings) forbiddenSettings;
  leakedEnv = builtins.filter (k: builtins.hasAttr k cfg.extraEnvironment) forbiddenEnv;
in
{
  options.services.turnoutd = {
    enable = mkEnableOption "the Turnout Code headless node daemon (`turnoutd`) as a system service";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.turnoutd;
      defaultText = lib.literalExpression "turnout.packages.\${system}.turnoutd";
      description = "The node daemon package (headless; no desktop dependencies).";
    };

    user = mkOption {
      type = types.str;
      default = "turnoutd";
      description = "System user the node daemon runs as (created here).";
    };

    group = mkOption {
      type = types.str;
      default = "turnoutd";
      description = "System group the node daemon runs as (created here).";
    };

    extraGroups = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [
        "incus-admin"
        "podman"
      ];
      description = ''
        Supplementary groups for the node daemon user (for example `incus-admin` or `podman` to access
        local Incus or Podman sockets).
      '';
    };

    stateDirectory = mkOption {
      type = types.strMatching "[a-zA-Z0-9_-]+";
      default = "turnoutd";
      description = ''
        Name of the systemd StateDirectory (`/var/lib/<name>`), passed as `TURNOUT_HOME` (holds `node.key`,
        `local_cache.db`, `daemon.sock`, and default `code/` checkout root).
      '';
    };

    hubUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "https://turnout.example.com";
      description = "TURNOUT_HUB_URL: the Hub's HTTP(S) address (also how the daemon discovers the Hub's iroh id).";
    };

    hubEndpointId = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "TURNOUT_HUB_ENDPOINT_ID: the Hub's iroh id, when it should not be read from `hubUrl`.";
    };

    hubCaCert = mkOption {
      type = types.nullOr (types.either types.path types.str);
      default = null;
      example = "/etc/ssl/certs/lan-ca.pem";
      description = "TURNOUT_HUB_CA_CERT: extra PEM CA certificate trusted when talking to `hubUrl` over HTTPS.";
    };

    nodeName = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "incus-box";
      description = "TURNOUT_NODE_NAME: how this host is named in the Hub (default: the hostname).";
    };

    codeRoot = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/var/lib/turnoutd/code";
      description = "TURNOUT_CODE_ROOT: where project folders live (default: `<stateDirectory>/code`).";
    };

    worktreeRoot = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "TURNOUT_WORKTREE_ROOT: optional root for branch worktrees.";
    };

    runChats = mkOption {
      type = types.bool;
      default = true;
      description = "TURNOUT_RUN_CHATS: run chats (agents, terminals) on this host. Set `false` for a route/sandbox-only node.";
    };

    hostSandboxes = mkOption {
      type = types.bool;
      default = true;
      description = "TURNOUT_HOST_SANDBOXES: run built-in sandboxes here (Podman/Docker containers and krun/kata microVMs).";
    };

    allowUiConfigEdit = mkOption {
      type = types.bool;
      default = true;
      description = ''
        TURNOUT_ALLOW_UI_CONFIG_EDIT: allow editing `node.toml` from the Hub/UI over RPC.
        Set to `false` to keep this node's config strictly declarative via NixOS.
      '';
    };

    isolateNetwork = mkOption {
      type = types.bool;
      default = false;
      description = ''
        A network namespace per chat (TURNOUT_ISOLATE_NETWORK=1, Linux). Puts bubblewrap, passt, and
        util-linux on the daemon's PATH.
      '';
    };

    oci = {
      runtime = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "podman";
        description = ''
          TURNOUT_OCI_RUNTIME: `podman`, `docker`, a path to either, or `off`. Null: Podman, else Docker on PATH.
        '';
      };
      microvmRuntime = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "krun";
        description = ''
          TURNOUT_OCI_MICROVM_RUNTIME: OCI runtime for KVM microVMs (`krun`, `kata-runtime`, a path, or `off`).
          Null: auto-detect `krun` or `kata-runtime` when `/dev/kvm` is accessible.
        '';
      };
      cpus = mkOption {
        type = types.nullOr types.ints.positive;
        default = null;
        description = "TURNOUT_OCI_CPUS: CPUs per container sandbox (null: 2).";
      };
      memMib = mkOption {
        type = types.nullOr types.ints.positive;
        default = null;
        description = "TURNOUT_OCI_MEM_MIB: memory per container sandbox in MiB (null: 4096).";
      };
      network = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "TURNOUT_OCI_NETWORK: runtime network to attach sandboxes to (null: per-container network; `host` is refused).";
      };
    };

    environmentFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/run/secrets/turnoutd.env";
      description = ''
        Path to a `KEY=value` file kept outside `/nix/store` for enrollment secrets (`TURNOUT_JOIN_TOKEN`
        for one-time enrollment, or `TURNOUT_API_TOKEN` for auto-enroll). Once enrolled, node identity
        persists in `/var/lib/<stateDirectory>/node.key`.
      '';
    };

    extraPackages = mkOption {
      type = types.listOf types.package;
      default = [ ];
      example = lib.literalExpression "[ pkgs.podman pkgs.nodejs ]";
      description = "Extra programs on the daemon's PATH (agent CLIs, sandbox runtimes, build tools).";
    };

    languageServers = mkOption {
      type = types.listOf types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-language-servers.servers;
      defaultText = lib.literalExpression "turnout.packages.\${system}.turnout-language-servers.servers";
      example = lib.literalExpression "[ ]";
      description = ''
        Language servers exposed via `TURNOUT_LSP_PATH` for the Code page. Set `[ ]` on route-only or
        sandbox-only nodes to omit them.
      '';
    };

    settings = mkOption {
      type = toml.type;
      default = { };
      example = {
        cas_debounce_ms = 2000;
      };
      description = ''
        Additional `node.toml` options (docs/CONFIG.md). The typed options above and `extraEnvironment` win
        over it. Must not contain secrets (these end up in `/nix/store`).
      '';
    };

    extraEnvironment = mkOption {
      type = types.attrsOf types.str;
      default = { };
      example = {
        RUST_LOG = "info";
      };
      description = "Additional environment variables (must not contain secrets; these end up in `/nix/store`).";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = leakedSettings == [ ];
        message = "services.turnoutd.settings must not contain secrets (${lib.concatStringsSep ", " leakedSettings}); put them in services.turnoutd.environmentFile so they stay out of the world-readable /nix/store.";
      }
      {
        assertion = leakedEnv == [ ];
        message = "services.turnoutd.extraEnvironment must not contain secrets (${lib.concatStringsSep ", " leakedEnv}); put them in services.turnoutd.environmentFile so they stay out of the world-readable /nix/store.";
      }
    ];

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      extraGroups = cfg.extraGroups;
      home = stateDir;
      description = "Turnout Code node daemon";
    };
    users.groups.${cfg.group} = { };

    systemd.services.turnoutd = {
      description = "Turnout Code headless node daemon";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];

      path =
        cfg.extraPackages
        ++ [
          pkgs.findutils
          pkgs.gnugrep
          pkgs.gnused
        ]
        ++ lib.optionals cfg.isolateNetwork [
          pkgs.bubblewrap
          pkgs.passt
          pkgs.util-linux
        ]
        ++ [ "/run/wrappers" ];

      environment = {
        TURNOUT_HOME = stateDir;
        TURNOUT_NO_DOTENV = "1";
        TURNOUT_LSP_PATH = languageServerPath;
        HOME = stateDir;
        RUST_LOG = "info";
      }
      // lib.optionalAttrs (cfg.hubUrl != null) { TURNOUT_HUB_URL = cfg.hubUrl; }
      // lib.optionalAttrs (cfg.hubEndpointId != null) { TURNOUT_HUB_ENDPOINT_ID = cfg.hubEndpointId; }
      // lib.optionalAttrs (cfg.hubCaCert != null) { TURNOUT_HUB_CA_CERT = "${cfg.hubCaCert}"; }
      // lib.optionalAttrs (cfg.nodeName != null) { TURNOUT_NODE_NAME = cfg.nodeName; }
      // lib.optionalAttrs (cfg.codeRoot != null) { TURNOUT_CODE_ROOT = cfg.codeRoot; }
      // lib.optionalAttrs (cfg.worktreeRoot != null) { TURNOUT_WORKTREE_ROOT = cfg.worktreeRoot; }
      // lib.optionalAttrs (!cfg.runChats) { TURNOUT_RUN_CHATS = "0"; }
      // lib.optionalAttrs (!cfg.hostSandboxes) { TURNOUT_HOST_SANDBOXES = "0"; }
      // lib.optionalAttrs (!cfg.allowUiConfigEdit) { TURNOUT_ALLOW_UI_CONFIG_EDIT = "0"; }
      // lib.optionalAttrs cfg.isolateNetwork { TURNOUT_ISOLATE_NETWORK = "1"; }
      // lib.optionalAttrs (cfg.oci.runtime != null) { TURNOUT_OCI_RUNTIME = cfg.oci.runtime; }
      // lib.optionalAttrs (cfg.oci.microvmRuntime != null) {
        TURNOUT_OCI_MICROVM_RUNTIME = cfg.oci.microvmRuntime;
      }
      // lib.optionalAttrs (cfg.oci.cpus != null) { TURNOUT_OCI_CPUS = toString cfg.oci.cpus; }
      // lib.optionalAttrs (cfg.oci.memMib != null) { TURNOUT_OCI_MEM_MIB = toString cfg.oci.memMib; }
      // lib.optionalAttrs (cfg.oci.network != null) { TURNOUT_OCI_NETWORK = cfg.oci.network; }
      // lib.optionalAttrs (cfg.settings != { }) {
        TURNOUT_NODE_CONFIG = "${toml.generate "node.toml" cfg.settings}";
      }
      // cfg.extraEnvironment;

      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} run";
        User = cfg.user;
        Group = cfg.group;
        StateDirectory = cfg.stateDirectory;
        StateDirectoryMode = "0700";
        WorkingDirectory = stateDir;
        UMask = "0077";
        KillSignal = "SIGTERM";
        TimeoutStopSec = 20;
        Restart = "on-failure";
        RestartSec = 5;
      }
      // lib.optionalAttrs (cfg.environmentFile != null) { EnvironmentFile = cfg.environmentFile; };
    };
  };
}
