# Turnout Code V1 — developer entrypoint. `just` lists recipes.
# Stack: Rust workspace (crates/*) + React/Vite/Tailwind (apps/web, pnpm) + Tauri v2 + SQLite.

set shell := ["bash", "-euo", "pipefail", "-c"]
set dotenv-load
set export

root := justfile_directory()
web_dir := "apps/web"
pnpm := env("PNPM", "pnpm")
cargo := env("CARGO", "cargo")
sqlx := env("SQLX", "sqlx")

# pkg-config modules the Tauri desktop app needs on Linux (provided by flake.nix).
desktop_libs := "glib-2.0 gtk+-3.0 webkit2gtk-4.1 javascriptcoregtk-4.1 libsoup-3.0 dbus-1"

# sqlx compile-time macros need an absolute path (rustc's cwd differs per crate).
export DATABASE_URL := "sqlite:" + root + "/.dev/hub/hub.db"

# Cargo commands never name a package with -p: features of shared dependencies are unified per
# selection, so `cargo run -p x` after `cargo build` compiles a second copy of half the dependencies.
# Default members: name the target (--bin, --example). With the desktop app: --workspace.

# List available recipes
default:
    @just --list --unsorted

alias help := default

# ---------------------------------------------------------------------------
# Setup
# ---------------------------------------------------------------------------

# One-time setup: .env, tool check, deps, dev DB
setup: env doctor install db

# Create .env from .env.example with random dev secrets (no-op if present)
env:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -f .env ]; then
      echo ".env exists (leaving untouched)"
    else
      pw="$(openssl rand -base64 18 | tr -d '/+=' | cut -c1-20)"
      tok="tok_dev_$(openssl rand -hex 20)"
      key="$(openssl rand -hex 32)"
      sed -e "s|^TURNOUT_ADMIN_PASSWORD=.*|TURNOUT_ADMIN_PASSWORD=${pw}|" \
          -e "s|^TURNOUT_API_TOKEN=.*|TURNOUT_API_TOKEN=${tok}|" \
          -e "s|^TURNOUT_SECRET_KEY=.*|TURNOUT_SECRET_KEY=${key}|" .env.example > .env
      chmod 600 .env
      echo "created .env (admin password + API token generated)"
    fi

# Verify required tools are installed
doctor:
    #!/usr/bin/env bash
    set -euo pipefail
    ok=1
    for t in cargo rustc git sqlite3 node "{{pnpm}}" "{{sqlx}}"; do
      if command -v "$t" >/dev/null 2>&1; then
        printf "  ok   %-8s %s\n" "$t" "$("$t" --version 2>&1 | head -1)"
      else
        printf "  MISSING %s\n" "$t"
        ok=0
      fi
    done
    [ "$ok" = 1 ] || { echo "install missing tools (prefer: nix shell nixpkgs#<pkg>)"; exit 1; }
    if [ "$(uname -s)" = Linux ]; then
      if command -v ld.lld >/dev/null 2>&1; then
        echo "  ok   ld.lld"
      else
        echo "  MISSING ld.lld, the linker in .cargo/config.toml (nix shell nixpkgs#lld)"
        exit 1
      fi
    fi
    if command -v cargo-nextest >/dev/null 2>&1; then
      echo "  ok   cargo-nextest"
    elif command -v nix >/dev/null 2>&1; then
      echo "  ok   cargo-nextest (from nixpkgs when just test runs)"
    else
      echo "  MISSING cargo-nextest, the test runner (cargo install cargo-nextest --locked)"
    fi
    just doctor-desktop 2>/dev/null || echo "  (only affects the desktop app)"

# Verify the desktop app's native libraries (Linux only)
doctor-desktop:
    #!/usr/bin/env bash
    set -euo pipefail
    [ "$(uname -s)" = Linux ] || exit 0
    command -v pkg-config >/dev/null 2>&1 || { echo "  MISSING pkg-config (run: nix develop)"; exit 1; }
    missing=""
    for l in {{desktop_libs}}; do
      pkg-config --exists "$l" || missing="${missing} ${l}"
    done
    if [ -z "$missing" ]; then
      echo "  ok   desktop libraries"
    else
      echo "  MISSING desktop libraries:${missing} (run: nix develop)"
      exit 1
    fi

# Install deps (pnpm into apps/web, cargo fetch)
install:
    cd {{web_dir}} && {{pnpm}} install --frozen-lockfile
    {{cargo}} fetch

# Create + migrate the dev Hub DB (.dev/hub/hub.db)
db:
    @mkdir -p .dev/hub .dev/daemon .dev/code
    @{{sqlx}} database create
    @{{sqlx}} migrate run --source migrations/hub

# Drop and recreate the dev Hub DB
db-reset:
    rm -f .dev/hub/hub.db .dev/hub/hub.db-shm .dev/hub/hub.db-wal
    just db

# ---------------------------------------------------------------------------
# Codegen
# ---------------------------------------------------------------------------

# Regenerate apps/web/src/bindings.ts from crates/protocol (specta)
bindings:
    {{cargo}} run -q --example export_bindings

# Regenerate every logo and icon file from brand/mark.svg
icons:
    nix shell nixpkgs#librsvg -c node brand/build.mjs

# Fail if bindings.ts is stale
check-bindings: bindings
    @git diff --exit-code -- {{web_dir}}/src/bindings.ts || { echo "bindings.ts is stale: run 'just bindings' and commit"; exit 1; }

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------

# Build Rust workspace (default members) + web UI
build: build-rust build-web

# cargo build (hub, daemon, cli, protocol, cas)
build-rust: db
    {{cargo}} build

# Type-check + bundle apps/web -> apps/web/dist
build-web:
    cd {{web_dir}} && {{pnpm}} run build

# The desktop app bundles apps/web/dist and doesn't compile without it.
[private]
_web-dist:
    @test -f {{web_dir}}/dist/index.html || just build-web

# Build the desktop app (release; the web UI is bundled into it)
build-desktop: doctor-desktop build-web
    {{cargo}} build -p turnout-desktop -p turnout-daemon --features turnout-desktop/custom-protocol --release

# Package macOS Turnout Code.app + DMG (dist/macos/)
macos-app *args:
    bash packaging/macos/bundle.sh {{args}}

# Release build of hub/daemon/cli
release: db build-web
    {{cargo}} build --release

# ---------------------------------------------------------------------------
# Run
# ---------------------------------------------------------------------------

# Run Hub (:7878) + Vite dev server (:5173) together
dev: db
    #!/usr/bin/env bash
    set -euo pipefail
    hub=; web=
    cleanup() {
      kill -TERM ${hub:-} ${web:-} 2>/dev/null || true
      wait ${hub:-} ${web:-} 2>/dev/null || true
    }
    trap cleanup INT TERM EXIT
    just dev-hub & hub=$!
    just dev-web & web=$!
    wait "$hub" "$web"

# Run everything as a user would: Hub + desktop app, no Vite
app: doctor-desktop db build-web
    #!/usr/bin/env bash
    set -euo pipefail
    {{cargo}} build --workspace
    hub=; desk=
    cleanup() {
      kill -TERM ${desk:-} ${hub:-} 2>/dev/null || true
      wait ${desk:-} ${hub:-} 2>/dev/null || true
    }
    trap cleanup INT TERM EXIT
    ./target/debug/turnout-hub & hub=$!
    ./target/debug/turnout-desktop & desk=$!
    wait "$hub" "$desk"

# Run turnout-hub against .dev/hub
dev-hub: db
    {{cargo}} run --bin turnout-hub

# Run turnoutd (TURNOUT_HOME=.dev/daemon) dialing the dev Hub
dev-daemon:
    @mkdir -p .dev/daemon .dev/code
    {{cargo}} run --bin turnoutd

# Run Vite dev server (proxies /api -> Hub)
dev-web:
    cd {{web_dir}} && {{pnpm}} run dev

# Run the desktop app on the Vite dev server (start `just dev` first)
dev-desktop: doctor-desktop _web-dist
    {{cargo}} build --workspace
    TURNOUT_DESKTOP_URL="${TURNOUT_DESKTOP_URL:-http://localhost:5173}" ./target/debug/turnout-desktop

# Run Vite (HMR) + Hub + desktop app, rebuilding and restarting Rust on change
watch: doctor-desktop db _web-dist
    #!/usr/bin/env bash
    set -euo pipefail
    watchexec_cmd=()
    if command -v watchexec >/dev/null 2>&1; then
      watchexec_cmd=(watchexec)
    elif command -v nix >/dev/null 2>&1; then
      watchexec_cmd=(nix shell nixpkgs#watchexec -c watchexec)
    else
      echo "MISSING watchexec (prefer: nix shell nixpkgs#watchexec)"
      exit 1
    fi
    vite=
    cleanup() {
      [ -n "${vite:-}" ] && kill -TERM "$vite" 2>/dev/null || true
      wait "${vite:-}" 2>/dev/null || true
    }
    trap cleanup INT TERM EXIT
    (cd "{{web_dir}}" && exec {{pnpm}} exec vite) & vite=$!
    "${watchexec_cmd[@]}" -r --stop-signal SIGTERM --stop-timeout 5s -d 200ms \
      -w crates -w migrations -w Cargo.toml -w Cargo.lock \
      -e rs,toml,sql,json -i target -i .dev \
      -- just _watch-run

[private]
_watch-run:
    #!/usr/bin/env bash
    set -euo pipefail
    {{sqlx}} migrate run --source migrations/hub >/dev/null
    {{cargo}} build --workspace
    hub=; desk=
    stop() {
      kill -TERM ${desk:-} ${hub:-} 2>/dev/null || true
      wait ${desk:-} ${hub:-} 2>/dev/null || true
      exit 0
    }
    trap stop INT TERM HUP
    ./target/debug/turnout-hub & hub=$!
    addr="${TURNOUT_HUB_HTTP_ADDR:-127.0.0.1:7878}"
    addr="${addr/0.0.0.0:/127.0.0.1:}"
    if command -v curl >/dev/null 2>&1; then
      for _ in $(seq 100); do
        kill -0 "$hub" 2>/dev/null || exit 1
        curl -sf "http://${addr}/api/v1/health" >/dev/null 2>&1 && break
        sleep 0.05
      done
      for _ in $(seq 100); do
        curl -sf "${TURNOUT_DESKTOP_URL:-http://localhost:5173}" >/dev/null 2>&1 && break
        sleep 0.05
      done
    fi
    TURNOUT_DESKTOP_URL="${TURNOUT_DESKTOP_URL:-http://localhost:5173}" ./target/debug/turnout-desktop & desk=$!
    wait "$hub" "$desk"

# Run the turnout CLI: `just cli status`
cli *args:
    {{cargo}} run -q --bin turnout -- {{args}}

# ---------------------------------------------------------------------------
# Quality
# ---------------------------------------------------------------------------

# Run all tests (Rust and web at once)
test: db
    #!/usr/bin/env bash
    set -euo pipefail
    rust_log="$(mktemp)"
    web_log="$(mktemp)"
    trap 'rm -f "$rust_log" "$web_log"' EXIT
    just test-rust >"$rust_log" 2>&1 &
    p_rust=$!
    just test-web >"$web_log" 2>&1 &
    p_web=$!
    rc=0
    wait "$p_web" || rc=$?
    cat "$web_log"
    wait "$p_rust" || rc=$?
    cat "$rust_log"
    exit "$rc"

# Rust tests with nextest (default members); one test: `just test-rust <filter>`
test-rust *args: db
    #!/usr/bin/env bash
    set -euo pipefail
    # Linux: pasta (passt) for per-chat network tests (`isolate_network`), and a chat's screen
    # with a GTK app for computer-use tests (`runner/desktop/`), from nixpkgs if missing.
    pkgs=()
    command -v cargo-nextest >/dev/null 2>&1 || pkgs+=(nixpkgs#cargo-nextest)
    if [ "$(uname -s)" = Linux ]; then
      command -v pasta >/dev/null 2>&1 || pkgs+=(nixpkgs#passt)
      if ! command -v sway >/dev/null 2>&1; then
        pkgs+=(nixpkgs#sway nixpkgs#wayvnc nixpkgs#dbus nixpkgs#xwayland nixpkgs#at-spi2-core nixpkgs#yad)
      fi
    fi
    if [ ${#pkgs[@]} -gt 0 ] && command -v nix >/dev/null 2>&1; then
      exec nix shell "${pkgs[@]}" -c {{cargo}} nextest run {{args}}
    fi
    exec {{cargo}} nextest run {{args}}

# vitest (apps/web)
test-web:
    cd {{web_dir}} && {{pnpm}} exec vitest run --passWithNoTests

# fmt --check + clippy -D warnings + tsc + bindings freshness
lint: fmt-check clippy typecheck check-bindings

alias check := lint

# Format Rust code
fmt:
    {{cargo}} fmt --all

# Check Rust formatting
fmt-check:
    {{cargo}} fmt --all -- --check

# cargo clippy -D warnings (default members, all targets)
clippy: db
    {{cargo}} clippy --all-targets -- -D warnings

# TypeScript type-check apps/web
typecheck:
    cd {{web_dir}} && {{pnpm}} run typecheck

# ---------------------------------------------------------------------------
# Packaging & Clean
# ---------------------------------------------------------------------------

# Build the Nix packages (hub, turnoutd, turnout, desktop) and run `nix flake check`
nix-build:
    nix build .#turnout-hub .#turnoutd .#turnout .#turnout-desktop --no-link -L
    nix flake check -L

# Build the Hub image (Containerfile, target `hub`) as localhost/turnout-hub:latest
container:
    #!/usr/bin/env bash
    set -euo pipefail
    rt="${CONTAINER:-$(command -v podman || command -v docker || true)}"
    [ -n "$rt" ] || { echo "error: podman or docker is required" >&2; exit 1; }
    "$rt" build --format docker -f Containerfile --target hub -t localhost/turnout-hub:latest \
      --build-arg REVISION="$(git rev-parse --short HEAD)" .

# Build the Node daemon image (Containerfile, target `node`) as localhost/turnout-node:latest
container-node:
    #!/usr/bin/env bash
    set -euo pipefail
    rt="${CONTAINER:-$(command -v podman || command -v docker || true)}"
    [ -n "$rt" ] || { echo "error: podman or docker is required" >&2; exit 1; }
    "$rt" build --format docker -f Containerfile --target node -t localhost/turnout-node:latest \
      --build-arg REVISION="$(git rev-parse --short HEAD)" .

# Build optional Fedora 45 dev sandbox OCI image
sandbox-image *args:
    bash sandboxes/build.sh {{args}}

# Remove build artifacts (target/, apps/web/dist)
clean:
    {{cargo}} clean
    rm -rf {{web_dir}}/dist {{web_dir}}/*.tsbuildinfo

# Remove local dev state (.dev/: DBs, repos, vault, daemon home)
clean-dev:
    rm -rf .dev
