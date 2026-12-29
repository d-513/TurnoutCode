# NixOS module: the desktop app, plus (optionally) the node daemon as a systemd *user* service for every user.
# `nixosModules.desktop`. Per-user setups without root use `homeManagerModules.desktop`.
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
    environment.systemPackages = [
      cfg.package
    ]
    ++ lib.optional cfg.cli self.packages.${pkgs.stdenv.hostPlatform.system}.turnout;

    # The app's own node (in-process) finds the language servers, screen programs and node.toml the daemon options chose.
    environment.sessionVariables = nodeMode // (shared.sessionEnvironment cfg.daemon);
    environment.etc."xdg/autostart/dev.turnout.code.desktop" = lib.mkIf cfg.autostart { source = autostartEntry; };

    # The tray icon and GTK dialogs need these on the session bus / in dconf.
    programs.dconf.enable = lib.mkDefault true;

    systemd.user.services.turnoutd = lib.mkIf cfg.daemon.enable (
      let
        svc = shared.service cfg.daemon;
      in
      svc // { environment = svc.environment // { PATH = lib.mkForce svc.environment.PATH; }; }
    );
  };
}
