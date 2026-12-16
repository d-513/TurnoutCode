{
  description = "Turnout Code dev shell: native libraries for the Tauri desktop app on Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  # Rust, Node, pnpm and sqlx still come from the host (`make doctor`).
  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
    in
    {
      devShells = nixpkgs.lib.genAttrs systems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          # `.cargo/config.toml` links with `-fuse-ld=lld`. An unwrapped `ld.lld` from the user's profile skips Nix's
          # linker wrapper, so the binary gets no RUNPATH and can't find GTK/WebKit. Put the wrapped one first.
          wrappedLld = pkgs.runCommand "ld.lld-wrapped" { } ''
            mkdir -p $out/bin
            ln -s ${pkgs.llvmPackages.bintools}/bin/ld.lld $out/bin/ld.lld
          '';
        in
        {
          default = pkgs.mkShell {
            nativeBuildInputs = [
              pkgs.pkg-config
              wrappedLld
            ];
            buildInputs = with pkgs; [
              dbus
              glib
              gtk3
              libsoup_3
              librsvg # themes with SVG window buttons
              webkitgtk_4_1
            ];

            # The tray library is dlopen'ed, so it isn't covered by the binary's RUNPATH.
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.libayatana-appindicator ];

            # TLS support for WebKit, and dconf: without it GTK sees GNOME's defaults, not the user's settings.
            GIO_EXTRA_MODULES = "${pkgs.glib-networking}/lib/gio/modules:${pkgs.dconf.lib}/lib/gio/modules";

            # WebKit reads the microphone (dictation) through GStreamer: device discovery, PulseAudio/PipeWire sources,
            # conversion and resampling. An app outside a wrapper gets no plugins otherwise.
            GST_PLUGIN_SYSTEM_PATH_1_0 = pkgs.lib.makeSearchPathOutput "lib" "lib/gstreamer-1.0" [
              pkgs.gst_all_1.gstreamer
              pkgs.gst_all_1.gst-plugins-base
              pkgs.gst_all_1.gst-plugins-good
              pkgs.gst_all_1.gst-plugins-bad
              pkgs.pipewire
            ];

            # GTK file dialogs abort without their GSettings schemas.
            shellHook = ''
              export XDG_DATA_DIRS="${pkgs.gtk3}/share/gsettings-schemas/${pkgs.gtk3.name}:${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:''${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
            '';
          };
        }
      );
    };
}
