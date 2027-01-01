# home-manager module: the desktop app and the node daemon as a user service. `homeManagerModules.desktop`.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.turnout-desktop;
  shared = import ./daemon-options.nix { inherit lib pkgs self; };

  autostartEntry = pkgs.writeText "dev.turnout.code.desktop" ''
    [Desktop Entry]
    Type=Application
    Name=Turnout Code
    Exec=${lib.getExe cfg.package} --autostart
    Icon=turnout-code
    X-GNOME-Autostart-enabled=true
  '';
  # With the user service running the node, the app must attach to it (TURNOUT_DESKTOP_NODE=external): started first,
  # an in-process node would make the service exit ("another turnoutd already using") and restart in a loop.
  nodeMode = lib.optionalAttrs (cfg.daemon.enable && cfg.daemon.autostart) { TURNOUT_DESKTOP_NODE = "external"; };
in
{
  options.programs.turnout-desktop = {
    enable = lib.mkEnableOption "the Turnout Code desktop app";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.turnout-desktop;
      defaultText = lib.literalExpression "turnout.packages.\${system}.turnout-desktop";
      description = "The desktop app package (it embeds the web UI and a daemon).";
    };
    cli = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Also install the `turnout` CLI and interactive TUI.";
    };
    autostart = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Start the desktop app at login (an XDG autostart entry running `turnout-desktop --autostart`). Not the
        daemon's `autostart`, which is the systemd user service.
      '';
    };
    daemon = shared.options { prefix = "programs.turnout-desktop.daemon"; };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [
      cfg.package
    ]
    ++ lib.optional cfg.cli self.packages.${pkgs.stdenv.hostPlatform.system}.turnout;

    # The app's own node (in-process) finds the language servers, screen programs and node.toml the daemon options chose.
    home.sessionVariables = nodeMode // (shared.sessionEnvironment cfg.daemon);
    xdg.configFile."autostart/dev.turnout.code.desktop" = lib.mkIf cfg.autostart { source = autostartEntry; };

    systemd.user.services.turnoutd = lib.mkIf cfg.daemon.enable (
      let
        s = shared.service cfg.daemon;
      in
      {
        Unit = {
          Description = s.description;
          After = s.after;
        };
        Service = s.serviceConfig // {
          # Escape `\` and `"` for systemd quoted Environment= entries while preserving `%h`/`%u` specifiers.
          Environment = lib.mapAttrsToList (
            n: v: "\"${n}=${lib.escape [ "\\" "\"" ] v}\""
          ) s.environment;
        };
        Install.WantedBy = s.wantedBy;
      }
    );
  };
}
