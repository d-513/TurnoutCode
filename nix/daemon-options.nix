# Options and the systemd user service for the node daemon (`turnoutd`), shared by the NixOS desktop module and
# the home-manager module. Every option maps to a TURNOUT_* variable (docs/CONFIG.md); `settings` becomes a
# node.toml below them. Strict precedence: built-in defaults < node.toml < TURNOUT_* env vars < CLI flags.
{ lib, pkgs, self }:
let
  inherit (lib) mkOption mkEnableOption types;

  # TURNOUT_LSP_PATH for the chosen servers; the same store path as the packages' when unchanged.
  languageServerPath =
    cfg:
    if cfg.languageServers == [ ] then
      ""
    else
      "${self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-language-servers.env cfg.languageServers}/bin";

  # TURNOUT_DESKTOP_TOOLS, or TURNOUT_DESKTOP=off.
  screenVariables =
    cfg:
    if cfg.screens then
      { TURNOUT_DESKTOP_TOOLS = "${self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-desktop-tools}"; }
    else
      { TURNOUT_DESKTOP = "off"; };
  # Variables the desktop app's own node needs too (session variables in the modules).
  sessionEnvironment =
    cfg:
    {
      TURNOUT_LSP_PATH = languageServerPath cfg;
    }
    // screenVariables cfg
    // lib.optionalAttrs (!cfg.allowUiConfigEdit) {
      TURNOUT_ALLOW_UI_CONFIG_EDIT = "0";
    }
    // lib.optionalAttrs (cfg.settings != { }) {
      TURNOUT_NODE_CONFIG = "${(pkgs.formats.toml { }).generate "node.toml" cfg.settings}";
    };
in
{
  inherit languageServerPath sessionEnvironment;

  options =
    { prefix }:
    {
      enable = mkEnableOption "the Turnout Code node daemon (`turnoutd`) as a systemd user service" // {
        default = true;
      };

      package = mkOption {
        type = types.package;
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.turnoutd;
        defaultText = lib.literalExpression "turnout.packages.\${system}.turnoutd";
        description = "The daemon package.";
      };

      autostart = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Start the daemon at login (`default.target`). When off the unit is still installed and can be started
          with `systemctl --user start turnoutd`; the desktop app then runs its own daemon in-process.
        '';
      };

      hubUrl = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "https://turnout.example.com";
        description = "TURNOUT_HUB_URL: the Hub's HTTP address (also how the daemon finds the Hub's iroh id).";
      };

      hubEndpointId = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "TURNOUT_HUB_ENDPOINT_ID: the Hub's iroh id, when it should not be read from `hubUrl`.";
      };

      hubCaCert = mkOption {
        type = types.nullOr types.path;
        default = null;
        example = "/etc/ssl/certs/lan-ca.pem";
        description = "TURNOUT_HUB_CA_CERT: extra PEM CA certificate trusted when talking to `hubUrl` over HTTPS.";
      };

      nodeName = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "TURNOUT_NODE_NAME: how this computer is called in the app (default: the hostname).";
      };

      codeRoot = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "~/code";
        description = ''
          TURNOUT_CODE_ROOT: where project folders live. Pins the option above `node.toml`.
          `~` and `%h` mean the home folder.
        '';
      };

      worktreeRoot = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "TURNOUT_WORKTREE_ROOT: optional root for branch worktrees.";
      };

      runChats = mkOption {
        type = types.bool;
        default = true;
        description = "TURNOUT_RUN_CHATS: run chats (agents, terminals) on this computer.";
      };

      hostSandboxes = mkOption {
        type = types.bool;
        default = true;
        description = "TURNOUT_HOST_SANDBOXES: run built-in sandboxes here (Podman/Docker containers and krun/kata microVMs, Tart macOS VMs).";
      };

      allowUiConfigEdit = mkOption {
        type = types.bool;
        default = true;
        description = ''
          TURNOUT_ALLOW_UI_CONFIG_EDIT: allow editing `node.toml` from the desktop/web UI (local IPC and Hub RPC).
          Set to `false` to make this node's config read-only from the UI.
        '';
      };

      oci = {
        runtime = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "podman";
          description = ''
            TURNOUT_OCI_RUNTIME: `podman`, `docker`, a path to either, or `off`. Null: Podman, else Docker on
            PATH. Rootless Podman needs `/run/wrappers/bin` (newuidmap) on PATH, which `extraPath` has.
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
          description = "TURNOUT_OCI_NETWORK: a network of the runtime to attach sandboxes to (null: the runtime's own per-container network; `host` is refused).";
        };
      };

      isolateNetwork = mkOption {
        type = types.bool;
        default = false;
        description = ''
          A network namespace per chat (TURNOUT_ISOLATE_NETWORK=1, Linux). Puts bubblewrap, passt and
          util-linux on the daemon's PATH.
        '';
      };

      browser = mkOption {
        type = types.nullOr types.package;
        default = null;
        example = lib.literalExpression "pkgs.chromium";
        description = "Browser for the agents' browser_* tools (TURNOUT_BROWSER_PATH). Null: whatever is on PATH, else no browser tools.";
      };

      screens = mkOption {
        type = types.bool;
        default = true;
        description = ''
          A screen per chat for agents (computer use): GUI apps they start open on a private headless sway they see
          and drive with the desktop_* tools, and the user watches in the chat. Ships turnout-desktop-tools
          (TURNOUT_DESKTOP_TOOLS); false sets TURNOUT_DESKTOP=off.
        '';
      };

      environmentFile = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "%h/.config/turnout/daemon.env";
        description = ''
          File with `KEY=value` lines for secrets that must stay out of the Nix store: `TURNOUT_API_TOKEN`
          (auto-enrol with the Hub) or `TURNOUT_JOIN_TOKEN`. `%h` is the home folder.
        '';
      };

      settings = mkOption {
        type = (pkgs.formats.toml { }).type;
        default = { };
        example = {
          harness_cmd_codex = "codex-acp";
          oci_cpus = 4;
        };
        description = ''
          Any other node option (docs/CONFIG.md) as a node.toml, read by this service and the desktop app's own
          node (TURNOUT_NODE_CONFIG). The options above and `extraEnvironment` win over it. Not secrets.
        '';
      };

      extraEnvironment = mkOption {
        type = types.attrsOf types.str;
        default = { };
        example = {
          TURNOUT_HARNESS_CMD_CODEX = "codex-acp";
        };
        description = "More environment variables (not secrets).";
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = lib.literalExpression "[ pkgs.claude-code pkgs.nodejs ]";
        description = "Programs on the daemon's PATH: the agent CLIs and tools their chats run.";
      };

      languageServers = mkOption {
        type = types.listOf types.package;
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-language-servers.servers;
        defaultText = lib.literalExpression "turnout.packages.\${system}.turnout-language-servers.servers";
        example = lib.literalExpression "with pkgs; [ rust-analyzer nil clang-tools ]";
        description = ''
          Language servers for the Code page (TURNOUT_LSP_PATH), for this daemon and the desktop app's own. A
          server in a repo's Nix environment or on PATH wins over these. `[ ]` ships none.
        '';
      };

      extraPath = mkOption {
        type = types.listOf types.str;
        default = [
          "/run/wrappers/bin"
          "/etc/profiles/per-user/%u/bin"
          "%h/.nix-profile/bin"
          "/run/current-system/sw/bin"
        ];
        description = "More PATH entries after `extraPackages` (user services start with almost no PATH).";
      };
    };

  # The unit as `systemd.user.services.turnoutd`.
  service =
    cfg:
    let
      optionalPackages =
        cfg.extraPackages
        # `busctl` (portal/keyring probes) and the basics: a user service starts with almost no PATH.
        ++ [
          pkgs.systemd
          pkgs.findutils
          pkgs.gnugrep
          pkgs.gnused
        ]
        ++ lib.optionals cfg.isolateNetwork [
          pkgs.bubblewrap
          pkgs.passt
          pkgs.util-linux
        ]
        ++ lib.optional (cfg.browser != null) cfg.browser;
    in
    {
      description = "Turnout Code node daemon";
      wantedBy = lib.optional cfg.autostart "default.target";
      after = [ "network-online.target" ];
      environment = {
        PATH = lib.concatStringsSep ":" ([ (lib.makeBinPath optionalPackages) ] ++ cfg.extraPath);
        TURNOUT_NO_DOTENV = "1";
        RUST_LOG = "info";
      }
      // lib.optionalAttrs (cfg.hubUrl != null) { TURNOUT_HUB_URL = cfg.hubUrl; }
      // lib.optionalAttrs (cfg.hubEndpointId != null) { TURNOUT_HUB_ENDPOINT_ID = cfg.hubEndpointId; }
      // lib.optionalAttrs (cfg.hubCaCert != null) { TURNOUT_HUB_CA_CERT = "${cfg.hubCaCert}"; }
      // lib.optionalAttrs (cfg.nodeName != null) { TURNOUT_NODE_NAME = cfg.nodeName; }
      // lib.optionalAttrs (cfg.codeRoot != null) {
        TURNOUT_CODE_ROOT = lib.replaceStrings [ "~" ] [ "%h" ] cfg.codeRoot;
      }
      // lib.optionalAttrs (cfg.worktreeRoot != null) {
        TURNOUT_WORKTREE_ROOT = lib.replaceStrings [ "~" ] [ "%h" ] cfg.worktreeRoot;
      }
      // lib.optionalAttrs (!cfg.runChats) { TURNOUT_RUN_CHATS = "0"; }
      // lib.optionalAttrs (!cfg.hostSandboxes) { TURNOUT_HOST_SANDBOXES = "0"; }
      // lib.optionalAttrs cfg.isolateNetwork { TURNOUT_ISOLATE_NETWORK = "1"; }
      // lib.optionalAttrs (cfg.oci.runtime != null) { TURNOUT_OCI_RUNTIME = cfg.oci.runtime; }
      // lib.optionalAttrs (cfg.oci.microvmRuntime != null) {
        TURNOUT_OCI_MICROVM_RUNTIME = cfg.oci.microvmRuntime;
      }
      // lib.optionalAttrs (cfg.oci.cpus != null) { TURNOUT_OCI_CPUS = toString cfg.oci.cpus; }
      // lib.optionalAttrs (cfg.oci.memMib != null) { TURNOUT_OCI_MEM_MIB = toString cfg.oci.memMib; }
      // lib.optionalAttrs (cfg.oci.network != null) { TURNOUT_OCI_NETWORK = cfg.oci.network; }
      // lib.optionalAttrs (cfg.browser != null) { TURNOUT_BROWSER_PATH = lib.getExe cfg.browser; }
      // sessionEnvironment cfg
      // cfg.extraEnvironment;
      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        # Settings -> This computer and the app's `local` view talk to the daemon through its socket
        # (`$XDG_RUNTIME_DIR/turnout/daemon.sock`); the desktop app attaches to this daemon when it runs.
        Restart = "on-failure";
        RestartSec = 5;
        KillSignal = "SIGTERM";
        TimeoutStopSec = 20;
        UMask = "0077";
      }
      // lib.optionalAttrs (cfg.environmentFile != null) { EnvironmentFile = "-${cfg.environmentFile}"; };
    };
}
