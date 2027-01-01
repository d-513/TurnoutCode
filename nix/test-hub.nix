# NixOS VM test: the Hub service starts, answers /api/v1/health, serves the web UI and runs unprivileged.
{ pkgs, self }:
pkgs.testers.runNixOSTest {
  name = "turnout-hub";
  nodes.machine =
    { pkgs, ... }:
    {
      imports = [ self.nixosModules.hub ];
      services.turnout-hub = {
        enable = true;
        # Reaches the Hub through hub.toml (TURNOUT_HUB_CONFIG).
        settings.origin_poll_secs = 30;
        environmentFile = "${
          pkgs.writeText "turnout-hub.env" ''
            TURNOUT_ADMIN_PASSWORD=test-password
            TURNOUT_API_TOKEN=test-token
            TURNOUT_SECRET_KEY=1111111111111111111111111111111111111111111111111111111111111111
          ''
        }";
      };
    };
  testScript = ''
    machine.wait_for_unit("turnout-hub.service")
    machine.wait_for_open_port(7878)
    machine.succeed("curl -fsS http://127.0.0.1:7878/api/v1/health")
    machine.succeed("curl -fsS http://127.0.0.1:7878/ | grep -qi '<html'")
    machine.succeed("curl -fsS -H 'Authorization: Bearer test-token' http://127.0.0.1:7878/api/v1/projects")
    machine.succeed("curl -fsS -H 'Authorization: Bearer test-token' http://127.0.0.1:7878/api/v1/settings | grep -q '\"origin_poll_secs\":30'")
    machine.succeed("test -f /var/lib/turnout/hub.db")
    machine.succeed("ps -o user= -C turnout-hub | grep -q turnout-hub")
    machine.systemctl("stop turnout-hub.service")
    machine.succeed("systemctl show -p Result turnout-hub.service | grep -q success")
  '';
}
