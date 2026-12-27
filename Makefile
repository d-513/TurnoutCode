# Turnout Code V1 — developer entrypoint. `make help` lists targets.
# Stack: Rust workspace (crates/*) + React/Vite/Tailwind (apps/web, pnpm) + Tauri v2 + SQLite.

SHELL := /bin/bash
.DEFAULT_GOAL := help

# Load .env (gitignored) and export every variable to recipes.
-include .env
export

ROOT        := $(CURDIR)
WEB_DIR     := apps/web
PNPM        ?= pnpm
CARGO       ?= cargo
SQLX        ?= sqlx

# pkg-config modules the Tauri desktop app needs on Linux (provided by flake.nix).
DESKTOP_LIBS := glib-2.0 gtk+-3.0 webkit2gtk-4.1 javascriptcoregtk-4.1 libsoup-3.0 dbus-1

# Cargo commands never name a package with -p: features of shared dependencies are unified per
# selection, so `cargo run -p x` after `cargo build` compiles a second copy of half the dependencies.
# Default members: name the target (--bin, --example). With the desktop app: --workspace.

# Tests run with nextest: every test in its own process, all binaries at once (4x faster than
# `cargo test`, and the tests with a real node must be alone in their process anyway).
# Linux: pasta (passt) for the per-chat network tests (`isolate_network`), and a chat's screen with a GTK app
# for the computer-use tests (`runner/desktop/`), from nixpkgs if missing.
SCREEN_PKGS := nixpkgs\#sway nixpkgs\#wayvnc nixpkgs\#dbus nixpkgs\#xwayland nixpkgs\#at-spi2-core nixpkgs\#yad
TEST_PKGS := $(if $(shell command -v cargo-nextest),,nixpkgs\#cargo-nextest) \
  $(if $(filter Linux,$(shell uname -s)),$(if $(shell command -v pasta),,nixpkgs\#passt)) \
  $(if $(filter Linux,$(shell uname -s)),$(if $(shell command -v sway),,$(SCREEN_PKGS)))
TEST_PKGS := $(strip $(if $(shell command -v nix),$(TEST_PKGS),$(filter %cargo-nextest,$(TEST_PKGS))))
NEXTEST := $(if $(TEST_PKGS),nix shell $(TEST_PKGS) -c $(CARGO),$(CARGO)) nextest run
WATCHEXEC := $(if $(shell command -v watchexec),watchexec,$(if $(shell command -v nix),nix shell nixpkgs\#watchexec -c watchexec,watchexec))

# sqlx compile-time macros need an absolute path (rustc's cwd differs per crate).
DATABASE_URL := sqlite:$(ROOT)/.dev/hub/hub.db
export DATABASE_URL

.PHONY: help
help: ## Show this help
	@awk 'BEGIN{FS=":.*## "} /^[a-zA-Z0-9_.-]+:.*## /{printf "  \033[36m%-16s\033[0m %s\n",$$1,$$2}' $(MAKEFILE_LIST)

# ---------------------------------------------------------------------------
# Setup
# ---------------------------------------------------------------------------

.PHONY: setup
setup: env doctor install db ## One-time setup: .env, tool check, deps, dev DB

.PHONY: env
env: ## Create .env from .env.example with random dev secrets (no-op if present)
	@if [ -f .env ]; then echo ".env exists (leaving untouched)"; else \
	  pw=$$(openssl rand -base64 18 | tr -d '/+=' | cut -c1-20); \
	  tok="tok_dev_$$(openssl rand -hex 20)"; key=$$(openssl rand -hex 32); \
	  sed -e "s|^TURNOUT_ADMIN_PASSWORD=.*|TURNOUT_ADMIN_PASSWORD=$$pw|" \
	      -e "s|^TURNOUT_API_TOKEN=.*|TURNOUT_API_TOKEN=$$tok|" \
	      -e "s|^TURNOUT_SECRET_KEY=.*|TURNOUT_SECRET_KEY=$$key|" .env.example > .env; \
	  chmod 600 .env; echo "created .env (admin password + API token generated)"; fi

.PHONY: doctor
doctor: ## Verify required tools are installed
	@ok=1; for t in cargo rustc git sqlite3 node $(PNPM) $(SQLX); do \
	  if command -v $$t >/dev/null 2>&1; then printf "  ok   %-8s %s\n" $$t "$$($$t --version 2>&1 | head -1)"; \
	  else printf "  MISSING %s\n" $$t; ok=0; fi; done; \
	  [ $$ok = 1 ] || { echo "install missing tools (prefer: nix shell nixpkgs#<pkg>)"; exit 1; }
	@if [ "$$(uname -s)" = Linux ]; then command -v ld.lld >/dev/null 2>&1 && echo "  ok   ld.lld" || \
	  { echo "  MISSING ld.lld, the linker in .cargo/config.toml (nix shell nixpkgs#lld)"; exit 1; }; fi
	@command -v cargo-nextest >/dev/null 2>&1 && echo "  ok   cargo-nextest" || \
	  { command -v nix >/dev/null 2>&1 && echo "  ok   cargo-nextest (from nixpkgs when make test runs)" || \
	  echo "  MISSING cargo-nextest, the test runner (cargo install cargo-nextest --locked)"; }
	@$(MAKE) --no-print-directory -s doctor-desktop 2>/dev/null || echo "  (only affects the desktop app)"

.PHONY: doctor-desktop
doctor-desktop: ## Verify the desktop app's native libraries (Linux only)
	@[ "$$(uname -s)" = Linux ] || exit 0; \
	  command -v pkg-config >/dev/null 2>&1 || { echo "  MISSING pkg-config (run: nix develop)"; exit 1; }; \
	  missing=; for l in $(DESKTOP_LIBS); do pkg-config --exists $$l || missing="$$missing $$l"; done; \
	  if [ -z "$$missing" ]; then echo "  ok   desktop libraries"; \
	  else echo "  MISSING desktop libraries:$$missing (run: nix develop)"; exit 1; fi

.PHONY: install
install: ## Install deps (pnpm into apps/web, cargo fetch)
	cd $(WEB_DIR) && $(PNPM) install --frozen-lockfile
	$(CARGO) fetch

.PHONY: db
db: ## Create + migrate the dev Hub DB (.dev/hub/hub.db)
	@mkdir -p .dev/hub .dev/daemon .dev/code
	@$(SQLX) database create
	@$(SQLX) migrate run --source migrations/hub

.PHONY: db-reset
db-reset: ## Drop and recreate the dev Hub DB
	rm -f .dev/hub/hub.db .dev/hub/hub.db-shm .dev/hub/hub.db-wal
	$(MAKE) db

# ---------------------------------------------------------------------------
# Codegen
# ---------------------------------------------------------------------------

.PHONY: bindings
bindings: ## Regenerate apps/web/src/bindings.ts from crates/protocol (specta)
	$(CARGO) run -q --example export_bindings

.PHONY: icons
icons: ## Regenerate every logo and icon file from brand/mark.svg
	nix shell nixpkgs#librsvg -c node brand/build.mjs

.PHONY: check-bindings
check-bindings: bindings ## Fail if bindings.ts is stale
	@git diff --exit-code -- $(WEB_DIR)/src/bindings.ts || \
	  { echo "bindings.ts is stale: run 'make bindings' and commit"; exit 1; }

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------

.PHONY: build
build: build-rust build-web ## Build Rust workspace (default members) + web UI

.PHONY: build-rust
build-rust: db ## cargo build (hub, daemon, cli, protocol, cas)
	$(CARGO) build

.PHONY: build-web
build-web: ## Type-check + bundle apps/web -> apps/web/dist
	cd $(WEB_DIR) && $(PNPM) run build

# The desktop app bundles apps/web/dist and doesn't compile without it.
.PHONY: web-dist
web-dist:
	@test -f $(WEB_DIR)/dist/index.html || $(MAKE) --no-print-directory build-web

.PHONY: build-desktop
build-desktop: doctor-desktop build-web ## Build the desktop app (release; the web UI is bundled into it)
	$(CARGO) build -p turnout-desktop -p turnout-daemon --features turnout-desktop/custom-protocol --release

.PHONY: macos-app
macos-app: ## Package macOS Turnout Code.app + DMG (dist/macos/; pass MACOS_BUNDLE_ARGS for flags)
	bash packaging/macos/bundle.sh $(MACOS_BUNDLE_ARGS)

.PHONY: release
release: db build-web ## Release build of hub/daemon/cli
	$(CARGO) build --release

# ---------------------------------------------------------------------------
# Run
# ---------------------------------------------------------------------------

.PHONY: dev
dev: db ## Run Hub (:7878) + Vite dev server (:5173) together
	@$(MAKE) -j2 --no-print-directory dev-hub dev-web

.PHONY: app
app: doctor-desktop db build-web ## Run everything as a user would: Hub + desktop app, no Vite
	$(CARGO) build --workspace
	@$(MAKE) -j2 --no-print-directory app-hub app-window

.PHONY: app-hub app-window
app-hub:
	./target/debug/turnout-hub
app-window:
	./target/debug/turnout-desktop

.PHONY: dev-hub
dev-hub: db ## Run turnout-hub against .dev/hub
	$(CARGO) run --bin turnout-hub

.PHONY: dev-daemon
dev-daemon: ## Run turnoutd (TURNOUT_HOME=.dev/daemon) dialing the dev Hub
	@mkdir -p .dev/daemon .dev/code
	$(CARGO) run --bin turnoutd

.PHONY: dev-web
dev-web: ## Run Vite dev server (proxies /api -> Hub)
	cd $(WEB_DIR) && $(PNPM) run dev

.PHONY: dev-desktop
dev-desktop: doctor-desktop web-dist ## Run the desktop app on the Vite dev server (start `make dev` first)
	$(CARGO) build --workspace  # with turnoutd, which is installed into new sandboxes
	TURNOUT_DESKTOP_URL=$${TURNOUT_DESKTOP_URL:-http://localhost:5173} ./target/debug/turnout-desktop

.PHONY: watch _watch-run
watch: doctor-desktop db web-dist ## Run Vite (HMR) + Hub + desktop app, rebuilding and restarting Rust on change
	@command -v watchexec >/dev/null 2>&1 || command -v nix >/dev/null 2>&1 || \
	  { echo "MISSING watchexec (prefer: nix shell nixpkgs#watchexec)"; exit 1; }
	@set -euo pipefail; \
	  vite=; \
	  cleanup() { [ -n "$$vite" ] && kill -TERM $$vite 2>/dev/null || true; wait $$vite 2>/dev/null || true; }; \
	  trap cleanup INT TERM EXIT; \
	  (cd $(WEB_DIR) && exec $(PNPM) exec vite) & vite=$$!; \
	  $(WATCHEXEC) -r --stop-signal SIGTERM --stop-timeout 5s -d 200ms \
	    -w crates -w migrations -w Cargo.toml -w Cargo.lock \
	    -e rs,toml,sql,json -i target -i .dev \
	    -- $(MAKE) --no-print-directory _watch-run

_watch-run:
	@set -euo pipefail; \
	  $(SQLX) migrate run --source migrations/hub >/dev/null; \
	  $(CARGO) build --workspace; \
	  hub=; desk=; \
	  stop() { kill -TERM $$desk $$hub 2>/dev/null || true; wait $$desk $$hub 2>/dev/null || true; exit 0; }; \
	  trap stop INT TERM HUP; \
	  ./target/debug/turnout-hub & hub=$$!; \
	  addr="$${TURNOUT_HUB_HTTP_ADDR:-127.0.0.1:7878}"; addr="$${addr/0.0.0.0:/127.0.0.1:}"; \
	  if command -v curl >/dev/null 2>&1; then \
	    for _ in $$(seq 1 100); do \
	      kill -0 $$hub 2>/dev/null || exit 1; \
	      curl -sf "http://$$addr/api/v1/health" >/dev/null 2>&1 && break; \
	      sleep 0.05; \
	    done; \
	    for _ in $$(seq 1 100); do \
	      curl -sf "$${TURNOUT_DESKTOP_URL:-http://localhost:5173}" >/dev/null 2>&1 && break; \
	      sleep 0.05; \
	    done; \
	  fi; \
	  TURNOUT_DESKTOP_URL=$${TURNOUT_DESKTOP_URL:-http://localhost:5173} ./target/debug/turnout-desktop & desk=$$!; \
	  wait $$hub $$desk

.PHONY: cli
cli: ## Run the turnout CLI: make cli ARGS="status"
	$(CARGO) run -q --bin turnout -- $(ARGS)

# ---------------------------------------------------------------------------
# Quality
# ---------------------------------------------------------------------------

.PHONY: test
# Both at once: the Rust run waits on a few long tests while cores are free. Each one's output is
# shown when it ends (-O).
test: ## Run all tests (Rust and web at once)
	@$(MAKE) --no-print-directory -j2 -O test-rust test-web

.PHONY: test-rust
test-rust: db ## Rust tests with nextest (default members); one test: make test-rust T=<filter>
	@$(NEXTEST) $(T)

.PHONY: test-web
test-web: ## vitest (apps/web)
	cd $(WEB_DIR) && $(PNPM) exec vitest run --passWithNoTests

.PHONY: lint
lint: fmt-check clippy typecheck check-bindings ## fmt --check + clippy -D warnings + tsc + bindings freshness

.PHONY: check
check: lint ## Alias for lint

.PHONY: fmt
fmt: ## Format Rust code
	$(CARGO) fmt --all

.PHONY: fmt-check
fmt-check: ## Check Rust formatting
	$(CARGO) fmt --all -- --check

.PHONY: clippy
clippy: db ## cargo clippy -D warnings (default members, all targets)
	$(CARGO) clippy --all-targets -- -D warnings

.PHONY: typecheck
typecheck: ## TypeScript type-check apps/web
	cd $(WEB_DIR) && $(PNPM) run typecheck

# ---------------------------------------------------------------------------
# Clean
# ---------------------------------------------------------------------------

# Packaging (docs/Install.md). Nix builds from the flake's own source: new files must be tracked (`git add -N`).
.PHONY: nix-build
nix-build: ## Build the Nix packages (hub, turnoutd, turnout, desktop) and run `nix flake check`
	nix build .#turnout-hub .#turnoutd .#turnout .#turnout-desktop --no-link -L
	nix flake check -L

CONTAINER ?= $(shell command -v podman || command -v docker)
.PHONY: container
container: ## Build the Hub image (Containerfile) as localhost/turnout-hub:latest
	$(CONTAINER) build --format docker -f Containerfile -t localhost/turnout-hub:latest \
	  --build-arg REVISION=$$(git rev-parse --short HEAD) .

.PHONY: sandbox-image sandbox-vm-image sandbox-container-image
sandbox-image: ## Build shared Fedora bootc sandbox OCI image (localhost/turnout-sandbox:latest)
	bash sandboxes/build.sh oci

sandbox-vm-image: ## Build and import Fedora bootc Incus VM image (turnout-sandbox)
	bash sandboxes/build.sh incus-vm

sandbox-container-image: ## Build and import Fedora bootc Incus container image (turnout-sandbox-container)
	bash sandboxes/build.sh incus-container

.PHONY: clean
clean: ## Remove build artifacts (target/, apps/web/dist)
	$(CARGO) clean
	rm -rf $(WEB_DIR)/dist $(WEB_DIR)/*.tsbuildinfo

.PHONY: clean-dev
clean-dev: ## Remove local dev state (.dev/: DBs, repos, vault, daemon home)
	rm -rf .dev
