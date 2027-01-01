# Packages built from this repository's own source (rolling, no releases).
# Called from ../flake.nix: `import ./nix/packages.nix { inherit pkgs self; }`.
{ pkgs, self }:
let
  inherit (pkgs) lib;
  isLinux = pkgs.stdenv.hostPlatform.isLinux;

  unixPlatforms = [
    "x86_64-linux"
    "aarch64-linux"
    "x86_64-darwin"
    "aarch64-darwin"
  ];
  linuxPlatforms = [
    "x86_64-linux"
    "aarch64-linux"
  ];

  # "0-unstable-<commit date>": there are no version tags. The commit is in `rev`.
  date = builtins.substring 0 8 (self.lastModifiedDate or "19700101");
  version = "0-unstable-${date}";
  rev = self.shortRev or self.dirtyShortRev or "dirty";

  root = ../.;
  fs = lib.fileset;

  # The web UI: apps/web with pnpm (lockfile in apps/web/pnpm-lock.yaml).
  webSrc = fs.toSource {
    root = ../apps/web;
    fileset = ../apps/web;
  };

  # Only what decides the dependencies, so editing the UI doesn't refetch them.
  webDepsSrc = fs.toSource {
    root = ../apps/web;
    fileset = fs.unions [
      ../apps/web/package.json
      ../apps/web/pnpm-lock.yaml
      ../apps/web/pnpm-workspace.yaml
    ];
  };

  web = pkgs.stdenvNoCC.mkDerivation (finalAttrs: {
    pname = "turnout-web";
    inherit version;
    src = webSrc;
    pnpmDeps = pkgs.fetchPnpmDeps {
      inherit (finalAttrs) pname version;
      src = webDepsSrc;
      pnpm = pkgs.pnpm_11;
      fetcherVersion = 3;
      hash = "sha256-QIUMPxhKCLG0Hgm2c7JK07mxxWBF7vnGuJXxtAEpW18=";
    };
    nativeBuildInputs = [
      pkgs.nodejs
      pkgs.pnpm_11
      pkgs.pnpmConfigHook
    ];
    buildPhase = ''
      runHook preBuild
      pnpm run build
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      cp -r dist $out
      runHook postInstall
    '';
  });

  rustSrc = fs.toSource {
    root = root;
    fileset = fs.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../migrations
    ];
  };

  # sqlx's compile-time macros check queries against a database. Build it from the migrations instead of
  # a committed `.sqlx/` cache, which goes stale whenever a query changes and nothing checks it.
  schemaDb = ''
    export DATABASE_URL="sqlite:$NIX_BUILD_TOP/schema.db"
    for f in migrations/hub/*.sql; do
      ${pkgs.sqlite}/bin/sqlite3 "$NIX_BUILD_TOP/schema.db" < "$f"
    done
  '';

  common = {
    inherit version;
    src = rustSrc;
    cargoLock.lockFile = ../Cargo.lock;
    doCheck = false;
    # crates/daemon/build.rs: no `.git` in the build, so the commit comes from here (the desktop app compares it
    # with the daemon it attaches to).
    TURNOUT_COMMIT = rev;
    # The Cargo profile's `strip = "none"` is for dev builds; release binaries are stripped by Nix.
    meta = {
      platforms = unixPlatforms;
    };
  };

  # Hub, node daemon and CLI in one build; the packages below wrap them.
  workspace = pkgs.rustPlatform.buildRustPackage (
    common
    // {
      pname = "turnout-unwrapped";
      cargoBuildFlags = [
        "--bin"
        "turnout-hub"
        "--bin"
        "turnoutd"
        "--bin"
        "turnout"
      ];
      preBuild = schemaDb;
      meta = common.meta // {
        description = "Turnout Code hub, node daemon and CLI (unwrapped)";
      };
    }
  );

  wrap =
    {
      pname,
      bin,
      path,
      env ? { },
      description,
    }:
    pkgs.runCommand "${pname}-${version}"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
        meta = common.meta // {
          inherit description;
          mainProgram = bin;
        };
      }
      ''
        mkdir -p $out/bin
        makeWrapper ${workspace}/bin/${bin} $out/bin/${bin} \
          --suffix PATH : ${lib.makeBinPath path} \
          ${lib.concatStringsSep " " (lib.mapAttrsToList (n: v: "--set-default ${n} ${lib.escapeShellArg v}") env)}
      '';

  # What the Hub and the daemon run: git (all of their Git), gzip (git smart HTTP), ssh (origins over ssh),
  # and the shell basics. bwrap/pasta/nsenter (`isolate_network`) and a browser stay optional: the daemon module
  # adds them, and a missing one is reported by the app, not a crash.
  runtimePath = [
    pkgs.git
    pkgs.gzip
    pkgs.openssh
    pkgs.coreutils
    pkgs.bash
  ]
  ++ lib.optionals isLinux [
    pkgs.procps
    pkgs.hostname
  ];

  # Language servers for the Code page, shipped with the node (daemon and desktop app) as `TURNOUT_LSP_PATH`. A node looks
  # in the folder's Nix environment and its PATH first, so a repo's or the user's own server wins (AGENTS.md §5.17).
  # Left out for their size: clangd (clang-tools, ~2 GB), marksman (.NET); basedpyright is ~600 MB more than pyright.
  # The modules' `languageServers` option changes the set without rebuilding.
  defaultLanguageServers = with pkgs; [
    rust-analyzer
    typescript-language-server
    typescript # tsserver, for typescript-language-server
    pyright
    gopls
    nil
    vscode-langservers-extracted # json, css, html
    yaml-language-server
    taplo # TOML
    bash-language-server
    lua-language-server
    zls
  ];

  languageServersEnv =
    servers:
    pkgs.buildEnv {
      name = "turnout-language-servers";
      paths = servers;
      pathsToLink = [ "/bin" ];
    };

  turnout-language-servers = (languageServersEnv defaultLanguageServers).overrideAttrs (old: {
    meta = (old.meta or { }) // {
      platforms = unixPlatforms;
    };
    passthru = (old.passthru or { }) // {
      servers = defaultLanguageServers;
      env = languageServersEnv;
    };
  });

  # A screen per chat for agents (computer use, AGENTS.md §5.19): sway headless, wayvnc for the user's view, a private
  # D-Bus and the accessibility registry (`libexec/at-spi2-registryd`, found beside `bin/`). Given to nodes as
  # TURNOUT_DESKTOP_TOOLS by the modules (option `screens`) and the desktop app.
  turnout-desktop-tools = pkgs.buildEnv {
    name = "turnout-desktop-tools";
    paths = with pkgs; [
      sway
      wayvnc
      dbus
      xwayland
      at-spi2-core
    ];
    pathsToLink = [
      "/bin"
      "/libexec"
    ];
    meta = {
      description = "Headless Wayland screen tools for Turnout Code computer-use agents";
      platforms = linuxPlatforms;
    };
  };

  turnout-hub =
    (wrap {
      pname = "turnout-hub";
      bin = "turnout-hub";
      path = runtimePath;
      env.TURNOUT_WEB_DIST = "${web}";
      description = "Turnout Code Hub (HTTP/WS API, scheduler, Git mirrors) with the web UI";
    }).overrideAttrs
      (old: {
        passthru = (old.passthru or { }) // {
          inherit web rev;
        };
      });

  turnoutd = wrap {
    pname = "turnoutd";
    bin = "turnoutd";
    path = runtimePath;
    env.TURNOUT_LSP_PATH = "${turnout-language-servers}/bin";
    description = "Turnout Code node daemon (runs chats, syncs folders)";
  };

  turnout = wrap {
    pname = "turnout";
    bin = "turnout";
    path = [ pkgs.git ];
    description = "Turnout Code CLI and interactive TUI";
  };

  # Tauri v2 desktop app: the web UI is compiled into the binary (frontendDist = apps/web/dist).
  turnout-desktop = pkgs.rustPlatform.buildRustPackage (
    common
    // {
      pname = "turnout-desktop";
      src = rustSrc;
      cargoBuildFlags = [
        "--package"
        "turnout-desktop"
      ];
      buildFeatures = [ "custom-protocol" ];
      nativeBuildInputs = [
        pkgs.pkg-config
        pkgs.wrapGAppsHook3
        pkgs.librsvg
        pkgs.copyDesktopItems
      ];
      buildInputs = with pkgs; [
        dbus
        glib
        gtk3
        libsoup_3
        librsvg
        webkitgtk_4_1
        glib-networking
        gsettings-desktop-schemas
        libayatana-appindicator
      ]
      ++ (with pkgs.gst_all_1; [
        gstreamer
        gst-plugins-base
        gst-plugins-good
        gst-plugins-bad
      ])
      ++ [ pkgs.pipewire ];
      preBuild = ''
        ${schemaDb}
        mkdir -p apps/web
        cp -r ${web} apps/web/dist
        chmod -R u+w apps/web/dist
      '';
      desktopItems = [
        (pkgs.makeDesktopItem {
          name = "dev.turnout.code";
          desktopName = "Turnout Code";
          comment = "Control plane for coding agents";
          exec = "turnout-desktop";
          icon = "turnout-code";
          categories = [
            "Development"
            "IDE"
          ];
          startupWMClass = "dev.turnout.code";
        })
      ];
      postInstall = ''
        for size in 32 64 128 256 512; do
          mkdir -p $out/share/icons/hicolor/''${size}x''${size}/apps
          rsvg-convert -w $size -h $size ${../brand/icon.svg} \
            -o $out/share/icons/hicolor/''${size}x''${size}/apps/turnout-code.png
        done
        mkdir -p $out/share/icons/hicolor/scalable/apps
        cp ${../brand/icon.svg} $out/share/icons/hicolor/scalable/apps/turnout-code.svg
      '';
      preFixup = ''
        gappsWrapperArgs+=(
          --suffix PATH : ${lib.makeBinPath runtimePath}
          --set-default TURNOUT_LSP_PATH ${turnout-language-servers}/bin
          --set-default TURNOUT_DESKTOP_TOOLS ${turnout-desktop-tools}
          # The tray library is dlopen'ed, so the binary's RUNPATH doesn't cover it.
          --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ pkgs.libayatana-appindicator ]}
          # Microphone (dictation): WebKit reads it through GStreamer.
          --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : ${
            lib.makeSearchPathOutput "lib" "lib/gstreamer-1.0" (
              with pkgs.gst_all_1;
              [
                gstreamer
                gst-plugins-base
                gst-plugins-good
                gst-plugins-bad
                pkgs.pipewire
              ]
            )
          }
        )
      '';
      meta = common.meta // {
        platforms = linuxPlatforms;
        description = "Turnout Code desktop app (Tauri), embeds the node daemon";
        mainProgram = "turnout-desktop";
      };
    }
  );
in
{
  inherit
    turnout-hub
    turnoutd
    turnout
    turnout-language-servers
    ;
  turnout-web = web;
  turnout-unwrapped = workspace;
}
// lib.optionalAttrs isLinux {
  inherit
    turnout-desktop
    turnout-desktop-tools
    ;
}
