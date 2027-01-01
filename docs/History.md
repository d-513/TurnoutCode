# History

What each larger piece of work did, newest first, including what was not tested. Moved out of AGENTS.md; append new entries here.

* **Pre-alpha security hardening, Nix/container/CI completion, and docs site + GitHub Pages deployment.**
  1. *Hub, Daemon, CAS & Desktop security hardening:* Added strict WebSocket `Origin` validation across `/ws` and all 6 `proxy.rs` WS bridges (closing CSWSH from preview subdomains) plus cookie-auth CSRF (`Origin`/`Sec-Fetch-Site`) enforcement in `auth.rs`; sanitized upstream preview `Set-Cookie` (blocking `turnout_session`/`turnout_oidc_state` tossing and stripping `Domain=`), fixed preview `?token=` protocol-relative open redirects, stripped `?token=`/`Authorization` from upstream preview requests, and fixed chunked trailer budget reset (`proxy.rs`); added `X-Content-Type-Options`, `Referrer-Policy`, `X-Frame-Options`, and `frame-ancestors 'none'` headers (`api/mod.rs`, `proxy.rs::serve_static`); tightened `/artifacts/view/*` with network-isolating HTML CSP, scriptless non-HTML CSP, and `dashboards/` exclusion; restricted local `origin_url` and `BackendRoute::Direct` to admins, blocked Hub internal dirs (`repos/`, `vault/`, `ssh/`, `dashboards/`, `codegraph/`), added `GIT_ALLOW_PROTOCOL`, `--`, and disabled Hub OS `~/.ssh` fallback when a user has no Turnout SSH key (`api/projects.rs`, `git/{mod,refs}.rs`, `api/sandboxes.rs`); locked down `.turnout.toml` `[sandbox.incus].config` (denylisting `raw.*`, `security.privileged`, `security.idmap.*`, `security.syscalls.*`, `copy:`), allowlisted `.turnout.toml` `[sandbox.oci].runtime`, validated OCI/Tart image refs (`protocol/sandboxes.rs`, `scheduler/sandboxes.rs`, `executor/{oci,tart}.rs`), and blocked Nix `--accept-flake-config` / `${...}` injection (`runner/nixenv.rs`); enforced `nodes::get_owned` on `PATCH /blocks/{id}` and `plan_move`, sandbox `node_works_on` scoping on `LatestCasSnapshot`/`ReconcileOffline`/`WorkspaceReady` and `refs/turnout/offline/`, `head_commit` validation + `--end-of-options`, CAS `symlink_metadata` + symlink escape checks + memoized `glob_inner` (`cas/{snapshot,hydrate}.rs`), workspace/artifacts confinement on `show` MCP tool (`runner/media.rs`), masking of `BgOutput`/`BlockStatus.detail`/`ChatTitle`/`AppOutput` (`mask.rs`, `runner/mod.rs`), OAuth host validation + DCR rate limit + `resource` check (`oauth.rs`), OIDC discovery issuer match (`oidc.rs`), session invalidation on password change/reset + per-user burst rate limit + max password length + oldest-bucket eviction (`auth.rs`, `api/users.rs`, `db/sessions.rs`), zero-copy `/guest/turnoutd` (`api/sandboxes.rs`), startup rejection of template placeholder passwords/tokens + `0700` `hub_data_dir` (`hub/lib.rs`), non-admin redaction in `GET /settings`, dashboard unindexed sort RAM cap (`dashboards/store.rs`), and explicit Tauri CSP + Microphone origin check (`desktop/{tauri.conf.json,src/main.rs}`).
  2. *Containers, Nix & CI:* Pinned `pnpm@11.27.0` and added node `HEALTHCHECK` (`Containerfile`), excluded `*.env`/`*.pem`/`*.key` in `.containerignore`, emptied template secrets in `hub.env.example`, hardened `compose.yaml` node comments; fixed broken `nix/test-hub.nix` non-zero key, changed `nix/hub-module.nix` `environmentFile` to `types.nullOr types.str` with secret-leak assertions + `guestDaemonDir` + `SystemCallFilter`, escaped `nix/home-module.nix` env values, added `UMask = "0077"` to `nix/daemon-options.nix`, added standalone headless `nixosModules.node` (`nix/node-module.nix`), and exported `turnout`/`turnoutd`/`turnout-hub` for Darwin in `flake.nix`/`nix/packages.nix`; SHA-pinned all GitHub Actions across `container.yml` (now also building/publishing `turnout-sandbox`), `release.yml` (split build before Apple signing cert import, gated signing/notarization on `publish`, eliminated `source metadata.env` / inline `${{` / token-in-URL clone, hardened `render-cask.sh`), and added `.github/workflows/pages.yml` and `.github/workflows/nix.yml`.
  3. *Docs site & reference docs:* Added `SITE_BASE`/`SITE_URL` base-path routing across `site/` (works at `/` and `/TurnoutCode/`), removed stale Firecracker/`fc_*`/`oci_image` and wrong `PORT`/`API_PORT`/`DB_PORT` references across `site/` and `docs/{Install,CONFIG}.md`, and added macOS Homebrew/DMG, Linux binaries, `turnout-node`, `nixosModules.node`, Caddy/Nginx reverse-proxy snippets, `/mcp` + OAuth 2.1, TUI, Host CUA, Day-1 walkthrough, and upgrades/backups/troubleshooting docs.
  *Verified:* `just fmt`, `just lint`, `cargo clippy --workspace --all-targets -- -D warnings`, full `just test` (Rust nextest + Web Vitest), `nix flake show --all-systems` & module `nix eval`, `site/` Astro builds (both `/` and `/TurnoutCode`), `render-cask.sh` + workflow YAML checks. *Not live-tested:* GitHub Actions runner execution (`pages.yml`, `nix.yml`, `release.yml`, `container.yml`), KVM NixOS VM test execution, and live Apple notarization.

* **Always-explicit reasoning effort (no "Default" effort).**
  Removed the "Default" / harness-inherited effort option across protocol (`Block.effort: Effort`, `Effort::DEFAULT = High`, `HarnessKind::efforts()`, `Effort::nearest_for`, `UpdateBlockRequest.effort: Option<Effort>`, `ConfigureBlock.effort: Effort`), Hub (`migrations/hub/0058_explicit_effort.sql`, clamping on harness switch, subagent inheritance), daemon ACP runner (removed `default_effort` fallback), CLI/TUI (removed `__default__` picker item and `default`/`auto` slash args), and web UI (`RunSettings`, `ChatComposer`, `Composer`, `/effort` command, `resolveEffort`). *Not live-tested:* real ACP adapter sessions in a browser/desktop window.
* **Conversation smooth-scrolling deep fix (Chromium + WebKitGTK desktop).**
  Eliminated the per-frame main-thread layout thrashing, mid-scroll `scrollTop` cancellation, hover re-renders, sticky constraint overhead, and WebKitGTK software compositing that made conversation scrolling choppier than native Chromium sites: (1) `useFollow.ts` no longer runs `mark()` (20–60 `getBoundingClientRect()` calls) on every `scroll` frame or `innerScroll()` (`getComputedStyle`) on redundant `wheel`/`touchmove` ticks, caches `jumpShown` to avoid redundant `setState`, and tracks active user scrolling (`scrollend` / 120 ms idle) so `onResize` never writes `scrollTop` mid-animation (which previously aborted Chromium/WebKit's compositor smooth scroll); (2) `EventStream.tsx` suppresses mouse `setHover` React re-renders while actively scrolling, promotes the scroll container with `will-change-scroll`, and replaces `.track > li:has(.track-end)` with `data-ending`; (3) `SelectionQuote.tsx` only attaches its capture `window` `scroll`/`resize` listeners while a quote popover is open (`{ capture: true, passive: true }`); (4) `index.css` removes global `text-rendering: optimizeLegibility`, adds `contain: layout style` to `.track > li`, and scopes `.msg-sticky`'s `position: sticky` to hovered/pinned/focused/coarse-pointer rows instead of all messages; (5) `crates/desktop/src/main.rs` sets `HardwareAccelerationPolicy::Always` on Linux WebKitGTK so smooth scrolling uses GPU accelerated compositing. *Not live-tested:* physical Linux desktop WebKitGTK visual feel by eye.
* **Unified Identity, Dotfiles, Agent Setup & Auth model for Computers vs. Sandboxes.**
  Moved sandbox Git identity (`git_name`, `git_email`) from global `HubSettings` to per-user accounts (`migrations/hub/0057_user_git_and_dotfiles.sql`, `PATCH /api/v1/auth/me`, `AccountSettings.tsx`) alongside optional `dotfiles_repo` (non-fatal clone + `install.sh`/`bootstrap.sh`/`setup.sh` on sandbox provision across OCI, Incus, and Tart) and live sandbox chat injection via `ChatSetup` (`GIT_AUTHOR_*`/`GIT_COMMITTER_*`, never applied on normal computers). Added host-node auto-population in `Hello` (`local_git_identity()` → `db::users::fill_git_identity_if_unset`) so a user's blank Git identity is filled automatically the first time one of their computers connects. Stopped hijacking `XDG_CONFIG_HOME` in sandboxes (`profile.rs` uses `OPENCODE_CONFIG_DIR`, `credentials.rs` uses tool-specific `PATH_VARS` and only sets `XDG_CONFIG_HOME` if an uncovered `.config/` credential is granted), keeping sandbox `$HOME/.config` dotfiles visible. Added a centralized **All agents (Shared)** setup layer (`GET`/`PATCH /api/v1/agent-access/shared`, merged before per-agent overrides in `Scheduler::agent_profile` and shown at the top of `AgentSettings.tsx`). Separated **Agent logins** (default `auto`, `sandboxes: true`, `computers: false`) from **Tool & service credentials** in `CredentialsSettings.tsx`, clarified Hub Git Hosts vs. Sandbox credentials in UI copy, and documented the 4-bucket Computers vs. Sandboxes model in `site/src/pages/docs/capabilities.astro` and `configuration.astro`. *Not live-tested:* cloning a real remote dotfiles repo inside a live Incus/Podman/Tart sandbox.
* **15-item product & platform milestone: Host Session CUA (Linux+macOS) & VNC perf, App tab Sway GUI launch, Range-only port env vars, Commit CI intelligence, Usage tab, Hub Streamable HTTP MCP server + OAuth 2.1, Turnout TUI, WebKitGTK smooth scrolling + iOS Safari PWA hardening, and Web UI/UX polish.**
  1. *Host Session CUA & VNC viewer pipeline (`migrations/hub/0054_desktop_cua_mode.sql`, `runner/desktop/{host,host_linux,host_macos,coords,macos_keys,rfb_server,tool_defs}.rs`, `proxy.rs::vnc_bridge`):* Replaced boolean `use_desktop` with mutually exclusive `DesktopMode` (`off | isolated | host`), added Linux Wayland/X11 and macOS Aqua Host CUA backends with Retina coordinate mapping, single-chat ownership, `taken_over` emergency pause, `TURNOUT_HOST_DESKTOP=off`, embedded Tight-JPEG dirty-tile RFB 3.8 server, `wayvnc --max-fps=60`, 128 KiB QUIC-coalescing `vnc_bridge`, and persisted noVNC quality presets.
  2. *App tab graphical Sway launch (`protocol/src/{config,apps,api}.rs`, `runner/apps.rs`, `AppScreen.tsx`, `AppsView.tsx`):* Added `gui = true`, `width`, `height` on `.turnout.toml` `[[commands]]`, isolated Sway lifecycle per GUI run, per-user isolated `GET /apps/runs/{id}/screen` (over `vnc_bridge`) and `POST /apps/runs/{id}/desktop/take`, and interactive Screen | Output | Both viewer.
  3. *Range-only port env vars (`protocol/src/ports.rs`) & Timeline Commit CI intelligence (`migrations/hub/0055_commit_ci.sql`, `db/commit_ci.rs`, `forge/{github,gitlab,gitea,sync}.rs`, `lib/ci.ts`, `CommitMarks.tsx`, `Peek.tsx`):* Removed `PORT`, `API_PORT`, `DB_PORT`, `TURNOUT_PORT_OFFSET` (injecting only `TURNOUT_PORT_RANGE_START` and `TURNOUT_PORT_RANGE_END`); added SQLite-cached, non-blocking GitHub/GitLab/Gitea commit CI hydration, `ServerEvent::CommitCiUpdated`, and `CommitCiMark` popovers on the timeline.
  4. *Usage tab (`protocol/src/usage.rs`, `daemon/src/usage.rs`, `hub/src/{usage,api/usage}.rs`, `features/usage/UsageView.tsx`):* Added `#/usage` next to the user in the sidebar footer querying per-harness quotas across online `turnoutd` nodes (Claude Code, Codex, Antigravity, GitHub Copilot, OpenCode, Kimi Code, honest Grok/Qwen status) with 60 s per-user cache and `?refresh=1`.
  5. *Hub Streamable HTTP MCP server + OAuth 2.1 (`migrations/hub/0056_mcp_oauth.sql`, `hub/src/{oauth.rs,db/oauth.rs,mcp/{mod,tools}.rs}`, `OAuthAuthorize.tsx`, `AccountSettings.tsx`):* Added RFC 9728/8414/7591/7009/8707 OAuth 2.1 with PKCE S256 + refresh rotation + scope ceilings, `/mcp` with 42 user-scoped tools, consent UI at `#/oauth/authorize`, and connected app management in Account settings.
  6. *Turnout TUI (`crates/cli/src/tui/`, `nix/`, `packaging/macos/`, `.github/workflows/release.yml`):* Integrated full Ratatui + Crossterm TUI into `turnout` (`turnout` on TTY or `turnout tui`) with streaming Markdown, live WS events, slash commands, inline approval/question/credential prompts, commit/diff modal, and desktop/standalone Nix + macOS packaging.
  7. *WebKitGTK smooth scrolling & iOS Safari PWA hardening (`crates/desktop/src/main.rs`, `crates/hub/src/ws.rs`, `lib/{follow,viewport,history}.ts`, `api/ws.ts`, `docs/PWA_iOS_Audit.md`):* Re-enabled `set_enable_smooth_scrolling(true)` on Linux desktop, fixed upward smooth-scroll `follow.ts` race and horizontal wheel smoothing in `useTimeline.ts`, added 30 s WS Ping keepalive + foreground/bfcache reconnect, safe-area inset fixes, iOS audio unlock, and hardened `sw.js` cache gating.
  8. *Web UI/UX polish (`BlockView.tsx`, `RunSettings.tsx`, `Media.tsx`, `Wrote.tsx`, `icons.tsx`, `EventStream.tsx`, `Commit.tsx`):* Removed `"Beside the chat"` label in favor of a compact segmented Screen/Browser toggle, removed `"Default"` from model pickers (and `protocol/src/models.rs`), collapsed chat screenshots by default, replaced square track stops with minimal stroke glyphs, and unified uncommitted status + quick-commit into `CommitWidget`.
  *Verified:* Full `just lint` (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `tsc --noEmit`, `check-bindings`) + `just test` (full Rust nextest + Web Vitest) + `apps/web` production build. *Not live-tested:* real macOS hardware (CoreGraphics/TCC Host CUA, DMG builder), physical iPhone/iPad iOS Safari PWA checklist (`docs/PWA_iOS_Audit.md`), live external commercial OAuth/MCP clients, live external GitHub/GitLab/Gitea APIs, live commercial Claude/Codex/Copilot/Kimi accounts, and interactive physical TTY for TUI.
* **Replaced `Makefile` with `justfile`, added `turnout-node` container target, and unified rolling GitHub Releases.**
  Removed `Makefile` in favor of `justfile` (added `pkgs.just` to `flake.nix` devShell and updated all docs/scripts/codegen headers). Fixed pre-existing Linux compile/test bugs found by `just lint test` (`runner/desktop/{linux,mod,tests}.rs` visibility & module placement, and `executor/tart.rs::baked_marker_precedence` preserving host `PATH` so `awk` is found on NixOS). Added a `--target node` stage to `Containerfile` (sharing the `rust` build stage with `--target hub`), added `just container-node` and a commented Docker-socket passthrough `node:` service to `compose.yaml`, and updated `.github/workflows/container.yml` to build, smoke-test, and push multi-arch (`amd64` + `arm64`) `ghcr.io/<owner>/turnout-hub` and `ghcr.io/<owner>/turnout-node`. Replaced `.github/workflows/macos-app.yml` with `.github/workflows/release.yml` publishing one unified rolling GitHub Release (`rolling-<version>`, pruning past 10 including legacy `macos-*`) containing macOS `arm64` `.dmg` + Homebrew Cask update (`render-cask.sh` regex updated), Linux `amd64`/`arm64` standalone `turnoutd` + `turnout` CLI + `turnout-hub` tarballs, and `SHA256SUMS.txt`. Tested: `just fmt-check`, `just clippy`, `just typecheck`, full Rust nextest + Web Vitest suites, `render-cask.sh` syntax check. Not tested live: GitHub Actions workflow execution (`container.yml`, `release.yml`) and live container build.
* **Built-in browser upgrades (click actionability checks, annotated screenshots, batching, workspace-scoped uploads, and multi-tab management).**
  Hardened `browser_click` ([tools.rs](crates/daemon/src/runner/browser/tools.rs)) with pre-click actionability and occlusion checks (`disabled`, disabled `<fieldset>`, `visibility`, `pointer-events: none`, and `elementFromPoint` hit-testing across shadow DOM, same-origin iframes, and out-of-process iframes) plus an opt-in `force: true` escape hatch. Added pure-Rust Set-of-Mark screenshot annotation (`browser_screenshot { annotate: true }`, [annotate.rs](crates/daemon/src/runner/browser/annotate.rs)) drawing high-contrast bounding boxes and collision-avoiding `[eN]` pills with an element legend without mutating the page DOM. Added `browser_batch` (up to 20 sequential actions with stop-on-error and one final `diff`/`snapshot`/`screenshot`/`none` observation), workspace-scoped `browser_upload` (`DOM.setFileInputFiles`, strictly canonicalizing paths inside the chat's branch folder to block `..` and symlink escapes), and `browser_tabs` (`list`/`switch`/`new`/`close` with stable 1-based `TabBook` IDs, clean session detach/reattach, and `Target.targetDestroyed` synchronization). Tested: unit tests (`annotate.rs`, `resolve_upload_paths`, tool count/schema size), live real-Chrome integration tests (`runner::browser::tests::*` and `hub-tests::browser_tests` via Google Chrome), and full `make lint test`. Not tested live: real coding-agent ACP session invoking the new tools in the web UI.
* **Native sandbox imaging overhaul, chat pinning, sidebar grouping/filtering, and unconfigured sandbox hiding.**
  Hid unconfigured/misconfigured sandbox providers from `NodeSelector.tsx` (`selectableProviders()`). Added Hub-synced chat pinning (`migrations/hub/0052_block_pinned.sql`, `blocks.pinned_at`, `UpdateBlockRequest.pinned`, Pinned sidebar section, Pin toggle in `BlockView`/`BranchGraph`/`Palette`). Added a sidebar view/filter popover (`SidebarViewButton` in `Layout.tsx`, `lib/sidebar.ts`: group by Branch / Flat / Status / Agent / Node and filter All / Active / Needs you, persisted to `localStorage`). Overhauled sandbox imaging (`migrations/hub/0053_sandbox_imaging_v3.sql`): removed raw Firecracker (`executor/firecracker.rs`, `executor/uds.rs`, `SandboxBackendKind::Firecracker`, `FirecrackerSettings`) and `fedora-bootc` / `bootc-image-builder` defaults; replaced Linux microVMs with Podman/Docker `--runtime krun`/`kata-runtime` (`TURNOUT_OCI_MICROVM_RUNTIME`, Linux+`/dev/kvm` auto-detection, `OciSettings.{default_vm,runtime}`); switched built-in pullable defaults to Fedora 45 (`registry.fedoraproject.org/fedora:45`, `images:fedora/45/cloud`, `ghcr.io/cirruslabs/macos-sequoia-base:latest`); added per-project `.turnout.toml` `[sandbox]` / `[sandbox.{incus,oci,tart}]` and 5 Hub global `sandbox_default_*` settings (`hub.toml`, `TURNOUT_SANDBOX_DEFAULT_*`, `GET`/`PATCH /settings`, `HubSettings.tsx`, `nix/hub-module.nix`); added Incus native OCI pulls (`oci:...` and registry refs like `ghcr.io/...`) and full option overrides (`cloud_init`, `storage_pool`, `disk_size`, `secure_boot`, `extra_config` guarding `user.turnout.*`); and implemented baked-daemon detection (`/etc/turnout/baked-daemon` marker file, `$PATH`, `/opt/turnout/turnoutd`, `/opt/turnout-injected/turnoutd`) with minimal distro-agnostic `turnoutd`-only injection (direct Incus `/files` tar push + Docker `/archive` pre-injection + Hub HTTP fallback, zero package-manager installs). Rewrote `sandboxes/{Containerfile,build.sh}` as a clean Fedora 45 dev OCI image with optional `--with-turnoutd` baking. Tested: `make fmt-check`, `make clippy`, `make typecheck`, full Rust `nextest` suite, and full Web Vitest suite. Not tested live: booting real `podman --runtime krun` microVMs (macOS host), real Incus OCI pulls/VMs, and `nix flake check`.
* **Global configuration audit, strict `ENV > TOML > defaults` hierarchy, unified `node.toml` (local + remote UI editing), `allow_ui_config_edit`, and complete site docs.**
  Audited every global option across Hub, Node daemon, Desktop, CLI, Nix modules, `.env.example`, `docs/CONFIG.md`, and `site/src/pages/docs/`. Enforced strict precedence **built-in default < config file (TOML / UI edits) < `TURNOUT_*` env < CLI flags** everywhere (`crates/protocol/src/layered.rs::{env_overrides, env_switch}`, `crates/hub/src/{config,settings,api/settings}.rs`, `crates/daemon/src/config.rs`, `crates/desktop/src/prefs.rs`), keeping project-level settings in the Hub DB and `.turnout.toml`. Added env + `hub.toml` support for all 7 previously DB-only global Hub settings (`default_branch`, `sync_mode`, `agent_max_*`, `helper_agent_*`, `sandbox_git_*`, `sandbox_idle_stop_mins`) plus `allow_ui_config_edit` (`TURNOUT_ALLOW_UI_CONFIG_EDIT`) on both Hub and Node daemon (and `allowUiConfigEdit` in `nix/{hub-module,daemon-options}.nix`), rejecting UI edits when disabled (403 on Hub, RPC/IPC error on Node) or targeting env-pinned fields (409 on Hub). Consolidated daemon `settings.json` into a single `node.toml` (updating `turnoutd join`/`leave`, `SettingsStore`, IPC, and `RwLock<Lookup>` so `EXTRA` values reload live), and added remote node configuration endpoints (`GET`/`PATCH /api/v1/nodes/{node_id}/config` → `HubRequest::{GetNodeConfig, UpdateNodeConfig}`) plus local raw `node.toml` editing in `Settings → This computer` (`LocalSettings.tsx`) and remote `Nodes → Configure node.toml…` (`NodeConfigModal.tsx`). Normalized boolean switch parsing (`TURNOUT_NO_DOTENV` across all 4 binaries, `TURNOUT_ALLOW_INSECURE_KEY`, `TURNOUT_NO_SHELL_PATH`, `TURNOUT_DESKTOP`), fixed `oci_image` doc drift (`localhost/turnout-sandbox:latest`), cleaned up `.env.example`, and updated `docs/CONFIG.md` and `site/src/pages/docs/{configuration,deployment}.astro`. Tested: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, full Rust `nextest` suite (905/905 tests including new Hub precedence/lock + end-to-end real Hub+Daemon remote `node.toml` RPC tests), full Web Vitest suite (982/982 tests + `tsc`), and `site/` Astro check + static build. Not tested live: NixOS module evaluation (`nix flake check`) and interactive visual check inside Tauri desktop app.
* **macOS `.app` / `.dmg` packaging, Homebrew Cask rolling release workflow, and macOS GUI polish.**
  Added `crates/desktop/src/shell_env.rs` to hydrate `PATH` from the user's login shell (plus Nix/Homebrew/Cargo tool dirs) when `Turnout Code.app` is launched from Finder/Spotlight/Dock without clobbering terminal/`nix develop` environments, updated macOS About dialog (`menu.rs`) to display commit build metadata, expanded `crates/desktop/Info.plist` with `NSLocalNetworkUsageDescription` and `NSAppleEventsUsageDescription`, and taught `daemon/src/service.rs::stable_path` about Homebrew Caskroom paths. Created `packaging/macos/{bundle.sh,render-cask.sh,entitlements.plist}` and `make macos-app` to assemble self-contained `Turnout Code.app` (bundling `turnout-desktop`, sibling `turnoutd`, and `turnout` CLI), enforce zero non-system dylibs via `otool -L`, sign (ad-hoc by default or Developer ID + Hardened Runtime when configured), and build a compressed `.dmg`. Added `.github/workflows/macos-app.yml` (`macos-15` arm64) to build, smoke-test the mounted `.dmg`, optionally notarize/staple (recomputing SHA-256 after stapling), publish rolling `macos-*` GitHub Releases (pruning beyond latest 10), and push `Casks/turnout-code.rb` to `<owner>/homebrew-tap` via `HOMEBREW_TAP_TOKEN`. Documented Homebrew Cask + `nix-darwin` setup in `docs/Install.md`. Tested: `shell_env` and `service::stable_path` unit tests, `render-cask.sh` (`ruby -c` on ad-hoc and notarized templates), workflow YAML lint, local `make macos-app` bundle + mounted `.dmg` smoke test, and `make lint test`. Not tested live: GitHub Actions `macos-15` runner execution, live push to `homebrew-tap`, and Apple Developer ID notarization (no Apple Developer credentials in this environment).
* **Code Graph overhaul (base+diff multibranch, uncommitted indexing, automatic optional node SCIP, SpannerCG `SKILL.md`, UI cleanup, cross-project removal).**
  Refactored `crates/codegraph` (`store.rs` schema v2, `query.rs`), Hub (`codegraph.rs`, `db/codegraph.rs`, `api/codegraph.rs`, `scheduler/agents.rs`), Daemon (`runner/{scip,codegraph,artifacts,acp,mod,tools}.rs`), CLI, and `CodeGraphView.tsx`. Replaced N× per-branch node/edge duplication and alphabetical branch truncation with a single base-branch SQLite+FTS5 graph (`default_branch`, including uncommitted CAS/vault files marked `dirty = 1`) + shared `blob_cache` + live base+diff overlays for any branch (fixing line-shifted caller edge loss via `id_remap`, sorting warmed branches by recent activity, and auto-pruning deleted Git branches). Removed manual `POST .../scip` upload and all cross-project code (`code_repos`, `/codegraph/{repos,query}`, `cross_project`); added opt-in automatic SCIP (`scip_enabled`, `HubRequest::RunScipIndex` → `DaemonResponse::ScipIndex`, `daemon/src/runner/scip.rs` running `rust-analyzer`/`scip-typescript`/`scip-go`/`scip-python` via folder Nix env + `PATH` + `TURNOUT_LSP_PATH`). Ported SpannerCG's real agent skill into `crates/protocol/src/codegraph/SKILL.md` (written to `<state_dir>/skills/codegraph/SKILL.md` and referenced only when enabled). Stripped verbose prompt leaks from `CodeGraphView.tsx`. Tested: `crates/codegraph` unit tests, `daemon::runner::scip` tests, Hub integration tests (`codegraph_tests.rs`, including end-to-end real Hub+node iroh automatic SCIP + `SKILL.md`), CLI/Web Vitest tests, and `make lint test`. Not tested live: running a real `rust-analyzer scip` on a full Cargo workspace or visual desktop check.
* **Tart macOS VM sandbox provider (`SandboxBackendKind::Tart`, `executor/tart.rs`) and cleanup of macOS desktop runner.**
  Removed the shadow Tart VM launcher (`runner/desktop/macos.rs`, `rfb.rs`, `TURNOUT_DESKTOP_VM`) from `runner/desktop/` so virtual screens stay cleanly Linux Sway + WayVNC (with honest macOS status in `stub.rs` and Settings → This computer). Added **Tart** as a proper built-in macOS sandbox provider (`SandboxBackendKind::Tart`, `TartSettings`, `crates/daemon/src/executor/tart.rs`, wired into `executor::detect` on macOS, Hub `sandboxes/mod.rs` & `scheduler/sandboxes.rs`, and Nodes UI `backendForm.ts` / `BackendDialog.tsx` / `NodeModals.tsx` / `nodeTree.ts`): APFS CoW clones of `TURNOUT_TART_IMAGE` (default `ghcr.io/cirruslabs/macos-sequoia-base:latest`), headless `tart run --no-graphics` with read-only VirtioFS bootstrap sharing the host's macOS `turnoutd` binary, automatic loopback-to-`vmnet`-gateway Hub URL rewriting, and LaunchAgent-managed `turnoutd --host-sandboxes off` bootstrapped over SSH. Tested: unit tests in `executor/tart.rs` (config, `tart list --format json`, vmnet gateway rewriting, bootstrap script/env generation, error paths) plus full `make lint test`. Not tested live: booting a real Tart macOS VM (`tart` is not installed on this Mac).
* **Native opt-in Code Graph (`crates/codegraph`, Hub, Daemon MCP, CLI, Web UI).**
  Built a zero-setup native Rust Code Graph engine inspired by Google's SpannerCG without Spanner, Docker, or Node.js (`crates/codegraph`: native tree-sitter extraction for 11 languages, zero-dependency SCIP protobuf/JSON wire decoder, multi-tier cross-file symbol resolution + test-edge synthesis, isolated per-project SQLite + FTS5 store under `<data_dir>/codegraph/<project_id>.db` with content-addressed `blob_cache` keyed by `(content_hash, file_path)`, and compound `explore`/`impact`/`callers`/`callees`/`path`/`search`/`symbol` queries with budget-capped verbatim line-numbered source snippets and on-the-fly uncommitted `CasManifest`/vault overlay). Added Hub migration `0050_codegraph.sql`, `crates/hub/src/codegraph.rs` (opt-in disabled by default, bounded concurrency semaphore, debounced indexing on branch changes, branch prune & project delete cleanup, user-scoped `ServerEvent::CodeGraphChanged` live progress), user-scoped HTTP routes (`/projects/{id}/codegraph{,/index,/scip,/query}`, `/codegraph/{repos,query}`, plus `codegraph_enabled`/`codegraph_cross_project` on `PATCH /projects/{id}`), `.turnout.toml` `[codegraph]` config, lazily gated MCP tools (`code_explore`, `code_impact`, `code_callers`, `code_search`, `code_repos` + concise instructions only when enabled, sandbox & user project-scoping enforced), CLI (`turnout codegraph status|enable|disable|index|clear|explore|impact|import-scip|repos`), and the Signal-Diagram Web UI place (`#/projects/:id/codegraph`) with live status/progress, SCIP upload, settings, and interactive query/blast-radius workbench. Tested: `crates/codegraph` unit tests (all 11 languages, cache hits across branches, SCIP protobuf + JSON, dirty overlay, impact/tests), Hub integration tests (`codegraph_tests.rs`, including strict multi-user isolation), Daemon MCP tool gating tests, and Vitest web tests. Not tested live: real coding agent ACP session calling `code_explore` end-to-end or visual inspection in desktop WebKitGTK.
* **Opt-in virtual screens & extensible capabilities UX, DesktopPanel cursor fix & region screenshots, Sway titlebars/top bar, and macOS isolated VM screen backend.**
  Added per-project default capabilities (`migrations/hub/0051_project_capabilities.sql`: `default_use_browser = 1`, `default_use_desktop = 0` so virtual screens are opt-in by default; `Project`, `CreateProjectRequest`, `UpdateProjectRequest`, `.turnout.toml` `[capabilities]`). New chats inherit project defaults when omitted; `PATCH /blocks/{id}` notifies the holding or screen-reporting node (including idle chats with an open screen) via `HubRequest::ConfigureBlock` so turning screen/browser off closes it immediately; `Runner::chat_allows_desktop` fails closed. Built extensible `lib/capabilities.ts` + `blocks/Capabilities.tsx` (`CapabilitiesButton` popover in `Composer`/`ChatComposer` + `CapabilityList` in `ProjectsView` "Default capabilities…" modal and `CreateProjectModal`, removing duplicated switches from `RunSettings`). Fixed `DesktopPanel.tsx` cursor disappearing over noVNC in view-only mode (forcing visible `crosshair`/`default` cursor over noVNC's `cursor: none`, enabling `showDotCursor` on take-over) and added view-only click-and-drag region screenshot capture + full-screen capture (`desktopCapture.ts`, accurate in both `fit` letterboxed and `actual` scrolled modes) with Copy PNG, Save PNG, and Attach to chat. Updated Linux Sway config (`session.rs`, `linux.rs`) with clean ink-on-paper window titlebars (`default_border normal 2`, `title_format "%title — %app_id"`/`"%class"`) and a lightweight top `swaybar` status bar reading `<rt>/bar_status`. Researched macOS virtual display limits (single Aqua cursor/focus/pasteboard) and implemented a cross-platform `runner/desktop/` architecture with a pure-Rust RFB 3.8 client + VNC DES auth-translating proxy (`rfb.rs`), a Tart Apple Virtualization macOS VM backend (`macos.rs`, `TURNOUT_DESKTOP_VM`), and `LocalSettings.desktop` (`DesktopStatusInfo`) surfaced in Settings → This computer (`local.desktop`). Tested via Rust unit tests (including mock RFB 3.8 server with VNC DES auth, proxy gating, and macOS tools), Hub integration tests (`desktop_capabilities_tests.rs`), and web vitest suites. Not tested live: real Linux `sway`/`swaybar` visual rendering (built on macOS host) and live `tart` macOS VM boot (`tart` binary not installed on this host).
* **Multi-user isolation & optional OIDC authentication.**
  Added multi-user accounts (`migrations/hub/0049_multi_user.sql`: `users`, `user_identities`, `user_tokens`, `api_sessions.user_id`, and `owner_user_id` scoping across `projects`, `nodes`, `join_tokens`, `sandbox_backends`, `built_in_backend_settings`, `git_hosts`, `harness_profiles`, `harness_profile_bindings`, `credentials`, and `voice_settings`; per-user SSH keys `<data_dir>/ssh/<user_id>.key`). Added Argon2id PHC password hashing (`crypto.rs`), revocable personal API tokens (`tu_…`), `POST /auth/logout`, `GET /auth/me`, `PUT /auth/password`, `/auth/tokens`, and admin-only `/users` CRUD (`403` for non-admins on `/users` and `PATCH /settings`, self & last-admin guards, immediate session/token/WS revocation on disable/delete). Enforced strict per-user isolation across all HTTP routes (404 on cross-user ID lookups), WebSocket `/ws` (`ScopedEvent`), web previews & PTY/VNC/browser/TCP/LSP proxy routes, scheduler `pick_node`, and daemon RPC/Git streams. Implemented optional OIDC Authorization Code + PKCE (S256) (`crates/hub/src/oidc.rs`) with `tls::http()` discovery/JWKS caching, `ring` JWT signature verification (`RS256/384/512`, `ES256/384`, `EdDSA`), single-use state + HttpOnly cookie CSRF protection, safe relative `return_to`, `email_verified: true` guard, email/domain/group allowlists, admin promotion, `TURNOUT_DISABLE_PASSWORD_LOGIN`, and NixOS `services.turnout-hub.oidc.*` options (`nix/hub-module.nix`). Updated web UI (`Login.tsx`, cookie-session detection in `App.tsx`, sidebar account row + sign out in `Layout.tsx`, `Settings → Account`, admin-only `Settings → Users`, read-only `HubSettings` for non-admins) and added `turnout whoami` to CLI. Tested: full Rust suite including `auth_multi_user_tests.rs` (multi-user CRUD, Argon2id, PATs, disable + live WS kick, strict cross-user HTTP/WS/preview/scheduler/daemon isolation, and full OIDC flow against an in-process Ed25519 mock IdP) and full Vitest web suite (`Login.test.tsx`, `AccountAndUsers.test.tsx`, `SettingsView.test.tsx`). Not tested live: external third-party OIDC provider (Keycloak/Authentik/Okta) behind TLS reverse proxy and Tauri desktop OIDC flow.
* **Pre-deployment hardening (bootc VM agent/Nix/Secure Boot, authenticated previews, reverse-proxy/auth security, sandbox Git author & idle auto-stop, NixOS + Container prod defaults).**
  Fixed Fedora `bootc` VM image ([sandboxes/Containerfile](sandboxes/Containerfile), [sandboxes/build.sh](sandboxes/build.sh), `incus.rs`): added `incus-agent` systemd service + `tmpfiles.d` for `/var/nix` & `/var/opt/turnout`, installed single-user Nix via temporary non-root user (so `--no-daemon` works in Docker/Podman builds), added rootless→rootful Podman image transfer for `bootc-image-builder`, and set `security.secureboot=false` on Incus VMs. Hardened Hub auth & reverse-proxy handling (`auth.rs`, `proxy.rs`): required Hub auth on web previews (with `?token=` → `HttpOnly` cookie bootstrap + redirect, stripping `turnout_session` from upstream `Cookie`), forwarded `X-Forwarded-Proto` accurately, added `Secure` + cross-subdomain `Domain` cookie attributes, and added login rate limiting (429 + `Retry-After`). Added `sandbox_git_name`, `sandbox_git_email`, and `sandbox_idle_stop_mins` to `HubSettings` (`PATCH /settings`, `HubSettings.tsx`, background idle auto-stop in `Scheduler::stop_idle_sandboxes`). Fixed production defaults: `cors_origins` defaults empty, `preview_domain` defaults `localhost`, `TURNOUT_HUB_IROH_ADVERTISE_ADDRS` advertises external UDP addrs in `/health`, `TURNOUT_NO_DOTENV=1` + `RUST_LOG=info` in `Containerfile`/`nix/*-module.nix`, Hub refuses all-zero `TURNOUT_SECRET_KEY` (unless `TURNOUT_ALLOW_INSECURE_KEY=1`), `TURNOUT_HUB_CA_CERT` adds custom HTTPS root CAs in `turnoutd`, added `extraGroups`/`firewallInterfaces`/`allowLocalProjects`/`irohAdvertiseAddrs` to `nix/hub-module.nix` and `hub.env.example` for `compose.yaml`. Not tested live: full `make sandbox-vm-image` build (needs sudo) and NixOS VM rebuild.
* **Opinionated Sandboxes overhaul (Proxmox removed, Fedora bootc shared base, Incus + Docker/Podman + Firecracker, project-scoped sandboxes, redesigned Nodes UI & nested NodeSelector).**
  Removed Proxmox completely (`proxmox.rs`, `ProxmoxSettings`, `SandboxBackendKind::Proxmox`, UI/tests/docs; migration `0048_sandboxes_v2.sql`). Added opinionated shared Fedora bootc base (`sandboxes/Containerfile`, `sandboxes/build.sh`, `make sandbox-image`/`sandbox-vm-image`/`sandbox-container-image`) baking in core dev tools, Node 24 + pnpm, Claude Code/Codex/OpenCode/Antigravity, uv, Rust, Nix (`sandbox=false`), Chromium, and Sway + WayVNC; `bootstrap_script` now fast-paths pre-baked images and falls back to both `dnf` and `apt-get`. Upgraded Incus to default to Fedora bootc VMs (`turnout-sandbox`, 4 vCPU / 4GiB / 30GiB root disk) with `start`/`stop` lifecycle (`POST /nodes/{id}/{start,stop}`). Added Connected Docker/Podman Engine API backend (`sandboxes/docker.rs`) alongside built-in `executor/oci.rs` (fixed `guest_hub_url` for Docker and loopback Hub addresses, shared Fedora bootc default image, Hub-stored built-in overrides in `built_in_backend_settings`) and audited/fixed Firecracker (background child reaping, TAP ensure on `start()`, git identity in MMDS). Added global `hub_guest_url` in Hub settings (`PATCH /settings`, Settings → Hub) + per-backend `hub_url` on all backends. Added `nodes.project_id` and `sandbox_backend_id` on `CreateBlockRequest`/`MoveChat` for 1-per-project auto-provisioned sandboxes + `<project>-2` additional VMs. Redesigned `NodesView.tsx` with topology overview bar, clear card/tree hierarchy, and visible configuration strips; added `NodeSelector.tsx` separating Standalone nodes vs Sandboxes with an inconspicuous nested project-VM dropdown and inline "+ New VM".
  Tested live: Connected Podman Engine API on rootless Podman (Podman detection via `/version`, automatic loopback rewrite to `host.containers.internal`, Fedora bootc container download of `turnoutd` with bundled libs, online join in 2 s, stop/start cycle), built-in OCI executor on rootless Podman (`real_containers_with_podman`), local Incus (`user-1000` Unix socket) probe (`lxc | qemu`) + container creation + bounded-timeout DHCP/curl fail-fast when NixOS host firewall drops `incusbr-1000:7878` + automatic rollback, plus full Rust (875 tests) and web (939 tests) suites. Not tested live: full `make sandbox-image` / `make sandbox-vm-image` (`bootc-image-builder`) build, Incus VM full join (needs NixOS firewall rule opening port `7878` on `incusbr-1000`), Firecracker microVM boot (`firecracker` binary not installed).
* **Settings UI review (3-agent council: structure & words, visual craft, interaction & states) and `[commit]` in `.turnout.toml`.**
  Settings: hid the empty 36px strip under the top bar (`Layout.tsx`); fixed 768px search bar overflow and ordered search result groups by best rank (with desktop-only entries last in browsers, arrow-key selection, preserved current agent, and new synonyms like `logout`, `runaway`, `polling`, `startup`, `move folder`, `github login`); Ctrl+K palette now jumps to the specific setting via `?at=`; moved `FieldRow` to a container-queried wide-label/320px-control layout (`wide` for paths/URLs/tokens/cards, `group` to remove dangling `<label for>`); upgraded section titles to `text-lg` (16px) and unified Agents sections onto `SectionHead`; moved Git hosts add/edit into a modal and reordered Hub (Git hosts, SSH key, Agent for small jobs, Subagent limits, Sync, Previews/branches/origin, This Hub, Sign out) with cross-links between Git hosts and Credentials; hid clean Save bars and surfaced server errors inside the sticky save bar; redesigned Credentials rows to two lines plus a `⋯` menu (no middle dots); cleaned up This computer (problems first, renamed "Run the node" and "Name and Hub", clearer folder/Hub hints, single-field Reset keeps other unsaved drafts); fixed `Agents` instructions draft being wiped on `updated_at` changes; fixed `Modal` focus restoration when a child uses `autoFocus`; added `onHubBack` reload and offline `NEEDS_HUB` disabling across Settings. Not tested: real desktop WebKitGTK, live connected nodes in Agents/Credentials, phone screenshots after edits.
* **Dashboards.** Pages agents make for a project (`docs/Dashboards.md`): files in the artifacts, a JS backend in a locked-down helper process on the Hub, a SQLite file
  each, posting from chats by `curl` or tool, a security mode and *Tell chats* only the user sets, a page in a double sandboxed frame, the same guide for every agent.
  Run for real: a Hub, a node and a scripted agent that built the guide's example from the guide, posted good and bad data, was told only after the user said so, and
  posted while the Hub was down (arrived once); the page in headless Chromium, light, dark and phone, live. A hostile page was tried in Chromium and in the desktop
  app's WebKitGTK. Not tested: a real coding agent with an account, macOS (the helper has no system-call filter there), Safari and Firefox, the real network with
  *Everything*, a Hub behind a TLS proxy, a dashboard offline in the desktop app end to end.
  Then attacked as a hostile dashboard, chat, page and node, and fixed: queues, logs, rows and slow queries that could fill or hold up the Hub; neighbours of the Hub with public
  addresses reachable by `fetch`; a line break in a title that ended "this is from a dashboard, not the user"; posts lost when the Hub stopped with them in memory. Decided from it: what the user
  allows is exactly what they were shown (409 `stale`), the raised modes hold for `branches`, `events` and `timers` too, what a sandbox wrote starts with its own data only,
  50 dashboards a project and half of the helpers for one, posts wait on the node until the Hub's final answer. Checked with a real Hub and node: a link that breaks while three
  scripts post (each post once, in order), a post cut off in the middle of a call and a node that restarts after it, foreign tokens, hosts and origins. A Hub killed with SIGKILL
  while a chat posted: the waiting posts arrived once, in order. Not tested: a real sandbox (its tier was set by hand).
* **Chat scrolling that lets go, and a column that uses wide windows.** The user: scrolling broke while an agent wrote. Causes in
  `EventStream.tsx`: every scroll event counted as the user's and re-decided "stick" by distance (< 80px from the end), so a touchpad's
  or finger's first pixels, or a notch of the wheel, stuck again and the next chunk yanked the view back (measured: 30 touchpad steps
  of 8px ended 324px *lower*); a scroll event measured after more text had arrived (our own write, a deferred Markdown render) could
  unstick it for good, so in one run following never started; the ResizeObserver only followed for 2 s after an items change; a held
  scrollbar was fought; the browser's anchoring (absent in WebKitGTK, the desktop app) was the only thing holding a reader in place.
  Now `lib/follow.ts` (pure, tested) decides and `blocks/useFollow.ts` does it: one ResizeObserver follows the end before paint or keeps
  our own anchor (the deepest element at the view's top edge; `overflow-anchor: none`), any move up (wheel, keys, touch, scrollbar
  held, our own writes recognised) stops following at once, opening a tool call keeps it where it was pressed, "Jump to latest" shows
  when away and something new came, pins go there by `scrollTop`. Measured in headless Chromium on a scratch Hub with a scripted
  agent streaming text, code, tables, edits and test output: 0 frames painted off the end while following; after a 40px wheel move,
  touchpad steps, PageUp, a 40px touch drag, a held scrollbar, 200px of growth above the view and the turn ending, the text read moved
  0px. Width: track, message bar, subagents line, task list and pins share `.chat-col` (grows with the window, 9rem margins for
  message actions, at most 72rem; `scrollbar-gutter: stable both-edges` so the track and the bar line up), prose capped at 70ch,
  code/tables/output use the column (DESIGN.md, The Chat Column Rule; pinned messages go to the left margin from 101rem). **Not
  tested:** WebKitGTK (the desktop app) and real phones, Safari's momentum scrolling, the scrollbar drag beyond a press-hold-release
  (headless Chromium's thumb drag didn't move), the Screen/Browser panes (checked with a file pane instead: no screen tools on the
  scratch node).
* **Markdown preview in the Code page.** `.md`/`.markdown`/`.mdx` files get Source | Preview | Side by side (`features/code/MarkdownPreview.tsx`, pure logic in `markdown.ts`), Mod+Alt+V to toggle, the last choice per file kept in localStorage (Preview by default for read-only files). Reuses `blocks/Markdown.tsx` unchanged (links and images through its `components`). Repo links open in the workbench, anchors scroll, external links open in a new tab; repo SVGs show, other images show their alt text (the file API returns text only). Also fixed: `Layout.tsx` had a hover fade that failed `hover.test.ts`. Tested: vitest (logic and component), a real Hub + node + Vite in headless Chromium (origin and local version, light and dark, phone width, side by side, link and anchor clicks, shortcut). Not tested: offline with the Hub down, the desktop app, Safari/WebKitGTK, a link to a file missing from origin's tree (it opens the "isn't here" notice).
* **Try N× removed.** The user found Tries odd (nothing marked a chat as a try) and wanted steps only. Gone: `POST /projects/{id}/trials`,
  `GET /trials/{id}`, `POST /trials/{id}/keep`, the scheduler's compare/keep code (`scheduler/tasks.rs`; its `Busy` enum is now a set of
  task chats), `Trial*`/`KeepTry*` types, `Task.trial`, `TrialId`, the verdict's `pick` (protocol, daemon `verdict` tool), `db::tasks` trial
  functions, and in the web the Tries place (`TriesView`, `TrialView`, routes `…/tries`, `…/tries/:trial`, `IconTries`, the composer's
  "Tries" picker, Cmd/Ctrl+3 at project level: a project has two places now). Migration `0044_no_tries.sql` rebuilds `tasks` and `reviews`
  without `trial_id` and drops `trials`. Kept: the single-chat task (Step picker "Task": goal, check, reviewer, round limit) and its
  hidden reviewer, which have their own entry in the composer. Not tested by hand in the app: only `make lint test` and the migration on a
  fresh `.dev` DB (a Hub with real trial rows was not migrated). Older entries below still name Tries as they were then.

* **The place row is a switch with icons, not tabs.** The user found the "Chat Code Terminal App" row with its underline odd and
  tab-like and asked for icons. Now one switch (`Layout.tsx::PlaceRow`, DESIGN.md The Place Switch): icon + word segments on a faint grey
  track, the current one lifted onto the overlay colour with a hairline and a small shadow; icons alone where the row is under 34rem
  (`@container/places`), words kept for screen readers; `aria-current`, `aria-keyshortcuts`, the shortcut in the tooltip, 44px segments on
  coarse pointers. One icon per place in `components/PlaceIcon.tsx` (new `IconTries`: attempts spreading out, one carried on), used by the
  row, the phone's bottom bar (the current one on a 9% ink segment instead of a line on top), the sidebar's project places and the
  palette's place entries. The side-pane toggles stay plain icons at the far end after the faint words "Beside the chat". Also fixed: in a
  narrow window the breadcrumb ran under the chat's facts (the branch now gives way and the crumb clips). Checked in headless Chromium on
  a scratch Hub, light and dark, desk wide/collapsed/narrow, a side pane, the palette, phone. **Not tested:** a touch tablet at desk width,
  macOS/WebKitGTK in the desktop app, keyboard focus ring by eye.
  Same change, the user's call: Terminal and App no longer open beside a chat (`?side=terminal|app`, the `pane` props of `TerminalView`
  and `AppsView` and their toggles are gone); they are places only. Screen and Browser still stand beside a chat.
* **Effort is its own picker again; terminal tabs have an ×.** `RunSettings` always shows effort ("High" / "Default") beside the agent button at every width, no container query, and the button no longer repeats it. Terminal tabs each carry a × (active tab always, others on hover, touch always; middle-click closes) with a + after the tabs; the separate Close and header New terminal buttons are gone. Checked in Chromium on a scratch Hub, light/dark, desktop/phone (new chat, terminal). **Not tested:** the open chat's composer in a browser (same `RunSettings`), a real touch device, Ctrl+Shift+W (left out: browsers take it).
* **Scrolling and hover audit: hover answers at once, WebKitGTK scrolls without its wheel animation.** The user felt a delay when
  scrolling the Code page and elsewhere, and on hover. Measured on a scratch Hub + node with a 2 800-file repo, 76 uncommitted files,
  70 chats and 30 origin branches, in headless Chromium over CDP (synthesized wheel and key events, traces with `EventLatency`, rAF
  frame times, long tasks, React commits), dev and production builds, at 1× and 4× CPU throttling. In Chromium every surface (file
  tree, editor small/10k/20k lines, Changes with 44k DOM nodes, split diff, commit, sidebar, timeline, settings, artifacts, palette)
  draws at 60 fps at 1× with no long tasks, and a wheel step reaches the screen as fast as on a plain static page (first scroll update
  p50 28–40 ms against 42 ms): there is no scroll lag of the app's own in Chromium, dev or production. At 4× the CodeMirror paths
  have long tasks (split diff of 10k lines: wheel p95 172 ms; PageDown in 20k lines: 124 ms a key), almost all inside CodeMirror
  (`measure`, forced layout when it re-reads an empty DOM selection on every scroll of an unfocused editor, `@codemirror/merge`
  spacers), not in Turnout's extensions or React. Found and fixed: (1) hover faded in over 100–150 ms on ~100 controls per page
  (Tailwind `transition-colors`' default 150 ms, Button and segment `duration-150`, fields, cards, timeline sheets and labels):
  `--default-transition-duration: 0s` app-wide, the fades removed, motion (chevrons, switch knob, sheets) kept; a test
  (`test/hover.test.ts`) refuses a fade with a duration; (2) the desktop app turns off WebKitGTK's smooth scrolling, which plays every
  wheel step as an animation (`set_up_webkit`); (3) on Changes a large file that starts collapsed no longer spends the open-lines budget
  (an added 20k-line file collapsed every file after it; `startOpen`, `patchList.test.ts`). **Not tested:** the desktop app on
  WebKitGTK (no way to drive it here; the smooth-scrolling change is built, not measured), real phones, a chat track while an agent
  writes. Left alone: the timeline's non-passive wheel handler (needed for zoom and wheel-to-time), `Layout.tsx`'s and `EventStream.tsx`'s
  `transition-colors` classes (now instant through the default; left to the agents working there).

* **Sidebar tree: subagents under their parent, archived stays archived, "N settled" is the branch's own.** The user found the new tree
  glitchy. Causes: (1) every branch with any chat became a row, but a branch's list held only chats of its own, so a branch a subagent made
  (`main-rust-demo`) was a row with "No chats" inside, and finished one-shots' branches (kept by `tidy.rs`, or `cleaned_up`) lingered for
  good; (2) clicking such a row opened its newest chat, the subagent, whose settled parent on `main` then unfolded `main`'s "N settled": the
  settled chats "popping" on main; (3) the page's branch was exempt from Archived, so opening an archived chat moved its branch up among the
  normal rows. Now (`lib/sidebar.ts`, rules at its top): a branch only subagents work on gets no row (default branch, or Code/Terminal/App
  on it, excepted); subagents stay under their parent wherever they work, and their needs you / working roll up there; archived stays in
  "Archived (N)", which opens for the page's branch or chat; a branch without a lane goes there too unless an agent works there; a branch
  unfolds when it holds the page's chat. Chat rows centre the status mark, settle mark and subagent count on the title (one or two lines);
  the count is in the row's flow, so the settle mark no longer covers its running bar. The settle mark has its own room after the
  title, shown or not (on touch always shown), so a title never runs under it or reflows on hover. Checked in headless Chromium on a scratch Hub with
  seeded subagent chats, light and dark. **Not tested:** with real agents spawning subagents (data was seeded in SQLite), phones.

* **Offline hand-over sends the folder as it is; the timeline's speed test measures code, not the computer.** Two tests that failed
  under load. (1) `cleanup_tests::deleting_on_a_node_that_is_offline` (6 of 25 runs with 30 busy loops): a node stopped while a sync
  was on its way records it offline (`SyncOutcome::Offline`) with the manifest of that moment; at the next start
  `CasSync::reconcile` sent that **stale** manifest with the folder's **new** `HEAD`, so work made while the node was down (a commit and
  a new file) arrived as an old file list on the wrong base, and the deleted branch's folder was handed over a second time
  (`…-offline-laptop-2`). A product bug: `reconcile` now snapshots the folder itself (`CasSync::offline_manifest`, kept as the last
  manifest), `hand_over` no longer makes its own; the test also checks the snapshot's base is the folder's `HEAD`. After: 0 of 30 under
  the same load. (2) `graph.test.ts` "200 branches … within a frame": the median of runs still stretched past 16 ms on a loaded
  computer. Now the fastest of 30 interleaved runs of 50 and 200 branches: under 16 ms, and 4× the branches under 8× the time (an
  injected quadratic loop that stayed under 16 ms failed the ratio). **Not tested:** the old graph test never failed here even with 40
  busy loops, so its failure was not reproduced, only made less likely.

* **One navigator per level: the sidebar tree, fixed places, a side pane, Ctrl+K.** The user's call (2026-12-20), after a three-member
  design council: the tab strip duplicated the sidebar (four navigators for the same places) and is gone, with preview tabs, `handOverTab`,
  the tab keys, `turnout.tabs.*`, `lib/tabs.ts`, `store/tabs.ts`, `PlaceTabs.tsx` and the phone's title sheet. Now: the **sidebar is the
  tree** (`lib/sidebar.ts`, tested): project switcher, Timeline · Artifacts · Tries (new index page `features/tasks/TriesView.tsx`), New chat,
  branches newest work first folding open to their chats (subagents nested, "N settled" per branch, Archived folded), needs-you rolling up
  chat → folded branch → project switcher; no project-level Code/Terminal/Application rows, no agent logo or age on a chat row (two lines
  for the title, state and age on hover). **Top bar**: back/forward, breadcrumb project › branch ▾ › place › [parent ›] chat, needs-you
  count (list across projects, `N` = next), the palette. **Place row** under it: Chat · Code · Terminal · App (Timeline · Artifacts · Tries
  at project level), Cmd/Ctrl+1…4; each branch remembers its last place, chat and Code file (`lib/places.ts`, `store/remembered.ts`), so the
  breadcrumb's branch switcher keeps the place (Code keeps its view and that branch's file). **Side pane** `?side=terminal|app|screen|browser`
  beside a chat, toggled from the place row's end, `replaceRoute` (no history steps), full size or close in its bar; the Screen/Browser
  facts and the chat's branch picker went (moving a chat is its ⋯ menu "Move to another branch…"). The App place shows one branch (its
  "Branch…" adder went). New chat's composer has its own branch field. **Palette** Ctrl/Cmd+K (`lib/palette.ts` ranking, tested;
  `store/recent.ts`): recents, chats of every project incl. settled, places, branches, files, settings, actions; a phone sheet. Settings
  and Nodes show "← project › branch › place". Phone: top bar Back · branch · count; bottom bar Tree · Chat · Code · Terminal · App.
  Checked in headless Chromium against a real Hub + node with the fake agent (own data dir and ports): light and dark, desk (1440×900) and
  phone (390×844) — cold start, needs-you list and `N`, a chat, Code changes, App, Terminal beside the chat, another branch and Back, the
  palette finding a settled chat, Settings with its return link, the phone tree. A loose palette match (letters scattered across a
  setting's keywords matched "readme") was tightened. **Not tested:** the desktop app (WebKitGTK), the Screen/Browser panes with a real
  agent screen (none in the fake agent), dragging the pane's edge by hand, the palette's file results on a large repo.

* **Tabs you open and close, like an editor's.** The user's call (2026-12-20) on the derived strip: "unable to close tabs or open them,
  it just has everything as tabs, all chats, dumb and duplicating" (the sidebar already lists every chat by branch). Now the strip is only
  what you opened (`lib/tabs.ts` pure + tested, `store/tabs.ts`, `components/PlaceTabs.tsx`): going to a place opens its tab (one per place,
  remembering where in it you were), × / middle click / menu (Close, others, to the right, all) / keys close it, the active one closing goes
  right, else left, else the Timeline (home, never a tab). Drag or Ctrl/Alt+Shift+PgUp/PgDn reorders; per project in localStorage, restored
  on reload, pruned when a chat or branch is deleted. Keys: the desktop app has an editor's (Ctrl/Cmd+W, Ctrl+Tab, Ctrl+PgUp/PgDn,
  Ctrl/Cmd+1…9; in a terminal Ctrl+W stays the shell's, Ctrl+Shift+W closes); a browser keeps its Ctrl keys, so there Alt+W and
  Alt(+Shift)+PgUp/PgDn. **Preview tabs, kept**: one click opens an italic preview the next place replaces, so looking through the sidebar
  leaves one tab, not one per chat glanced at (which is the duplication the user disliked); typing or a button press on the page, a double
  click on the tab or the sidebar row, or a drag keeps it. Branch shown in a tab only when the open tabs span more than one. Overflow scrolls
  with the active tab kept in view and a "…" list. The "+" went (New chat is in the sidebar and `C`); New chat hands its tab to the chat it
  starts, "Beside the chat" hands a Screen/Browser tab back to its chat (`handOverTab`). The chat's Screen and Browser are opened from its
  facts in the top bar ("Screen", "Browser", beside the chat). The sidebar gained Terminal; its Code, Terminal and Application open on the
  page's branch. Phone: the title's sheet lists the open tabs with × and then the branch's places. Checked in headless Chromium against a
  real Hub (own data dir and ports, chats queued without a node): light and dark, desk and phone, overflow, the menu, the "…" list, and a
  click-through (sidebar clicks replace the preview, typing keeps it, Alt+W closes to the neighbour). **Not tested:** the desktop app
  (WebKitGTK; whether macOS's own Cmd+W menu item takes the key first), dragging by hand (only the drop logic, in jsdom), hover-only ×
  (headless hover didn't show), a real agent's screen/browser tabs.

* **Navigation: project › branch › place, with back and forward.** The user's call (2026-12-20): navigation should be hierarchical,
  with back/forward and tabs, and the Screen and Browser side panels showed only part of the picture. Three designs were compared in real
  screens (mock Hub, light and dark, desk and phone): A, editor tabs (opened by hand, closable, project-wide), rejected: six tabs already
  truncated their titles, each needed its branch repeated, they duplicated the sidebar's chat list and boxed everything; B, fixed sections
  of a chat (Chat, Screen, Browser, Terminal, Code, Changes), rejected: dead tabs when the agent has no screen, other chats on the branch
  out of reach, chat and branch places mixed up; C, chosen: the branch's places derived (`lib/places.ts`, `components/PlaceTabs.tsx`):
  its chats, the open chat's Screen and Browser after a "›", "+", then Code, Terminal, Application; on a phone the title opens them as a
  sheet. Back/forward in the top bar (`lib/history.ts`, entries stamped so the buttons know; Alt+←/→, Cmd+[ ], mouse buttons 3/4; phone:
  Back instead of the logo). The sidebar groups chats under their branch. Screen and browser are tabs (`#/blocks/:id/screen|browser`) or a
  resizable pane beside the chat (`?side=`, `SidePane.tsx`); both pictures fit whole ("Fit, 64%", `fit.ts`) or show at actual size with
  scrolling; the screen's box is placed (`absolute inset-0`) instead of stretched, which is what cut it off. The branch dropdown lost its
  Chat/Terminal/Code entries; the "Browser:"/"Screen:" facts became the tabs' tooltips. The Terminal tab opens the branch's terminal page (`features/terminal/TerminalView.tsx`, `…/terminal?branch=`); new route
  `…/app?branch=` (that branch's commands first). Screenshots of A, B and C: `.dev/nav-shots/` (gitignored). **Not tested:** the desktop
  app (WebKitGTK: Alt+arrows and the mouse's buttons, the stamp surviving its history; the screen's box sizing there, which was the suspected
  cause), Safari/iOS PWA, a real node's screen and browser (a mock Hub with Xvnc + websockify and a JPEG stream stood in), dragging the
  pane's edge by hand (only a stored width and the clamp were checked), many chats on one branch (the strip scrolls sideways).

* **Terminals belong to a branch + node, not a chat** (the user's call). A terminal is a shell on a branch's folder on one node, with an id; several per
  place. Opening one claims the branch like an application does (`Scheduler::claim_branch`, factored out of `start_app`): stays, comes to a node, or
  moves with a yes. The node prepares the folder, its Nix environment and `setup_cmd` (shown in the terminal), then the user's shell with a port block
  of its own (owner id like runs), so what listens in it is reported, stoppable and previewable. Hub keeps terminals in memory (`AppState.terminals`),
  the PTY socket is `/terminals/{id}/pty` and goes only to the node that has the branch. Removed: `/blocks/{id}/pty`, `PtyManager`, the chat's
  Terminal tab (`#/blocks/:id/terminal`), the restart fallback through `cached_blocks` (`cached_block_location`, `cached_blocks_on`). Web: Terminal
  page `#/projects/:id/terminal?branch=&node=`. Tests: daemon `runner::terminals::tests` (numbers, ports, setup, replay, exit, close), `pty` bridge,
  Hub registry tests, `hub-tests` `terminals_tests` (real Hub + two nodes: open, PTY over WS, `$PORT`, a listener found and stopped, second
  terminal, replay, move with `branch_elsewhere`, close), web `Terminal.test.tsx`, `shells.test.ts`. **Not tested:** the page in a browser (light,
  dark, phone), a sandbox node, a preview of a terminal's port through the Hub, Nix environments in a terminal, what a dead daemon's shell left
  running (shells get SIGHUP with the PTY; nothing like `apps/` group files is kept).
* **Icons for actions, one settle mark, condensed ports, no "Answered".** The settle control is one mark everywhere (`IconSettle`, a check in a
  circle; `components/Settle.tsx`): grey to settle, held down where a chat is settled (pressing it brings it back), in the chat's top bar (was
  the words Settle/Reopen), sidebar rows (was eye-off / refresh), timeline sheets and settled marks (was eye-off / an arrow round), both chat
  menus and the timeline's hide-settled toggle (was the eye). Words unified: "Settle chat" / "Bring back". Candidates compared in the top bar and
  sidebar, light and dark: a tray with an arrow (read as download), a siding with a buffer stop and a bare buffer stop (both cryptic), check in a
  circle (chosen). Commit (chat facts and dialog), Merge, Stop, Push and Bring in got an icon before the word. The ports fact is a plug + count
  that opens the panel (ports with globe/plug, block, variables). "Answered" is never shown (`format.ts::statusWord`). DESIGN.md Icons rewritten.
  Checked in a browser on a local Hub + node with a scripted agent (light, dark, phone). **Not seen in a browser:** Stop's icon (needs a running
  agent), Push / Bring in on the timeline (needs origin ahead/behind), the Commit dialog.
* **Archived branches: one rule.** Audit found archived branches still shown on the project landing (Projects page branch list), in the Code
  page's branch switcher, the Application tab's "Show branch" list, the Bring together dialog (base, heads, chooser), the Step line's branches,
  and the New branch dialog; and the opposite bug: a chat on an archived branch had a blank branch picker (`branchOptions` dropped the current
  value). Now every default list goes through `lib/graph/branches.ts` (`unarchived`, `pickable(names, lanes, keep)`; `keep` = the branch the page is
  on, so deep links to archived branches still open). Hub: the default branch ignores an archive row (and drops it), the agents' `status` lists
  archived branches last. Tests: `pickable` (graph.test.ts), `branchOptions` keep (Archive.test.tsx), `the_default_branch_is_never_archived`.
  **Not tested:** the UI in a browser (no visual change besides fewer entries), phone shell.
* **Sync when connections break.** Audit of folder ↔ Hub ↔ origin sync for broken links, restarts and retries. Fixed: a push the Hub took
  while the node's link broke before the answer was never processed (`branches::received` ran only after a successful reply), so a branch
  offered from a folder never appeared and the next push found nothing to send; commits made while the link was down (process still running)
  reached the Hub's branch only at the next file change, and a sync that broke off half-way was never retried (`follow_files` skipped watched
  folders); outbox events were acked once written into the QUIC buffer, so a link that died lost them (now acked after the Hub answers a request
  sent after them); a `ReconcileOffline` whose answer was lost made a second quarantine branch and merge chat; an origin fetch whose caller gave up
  (chat start's 15 s wait, a closed HTTP request) was killed half-way, possibly between the fetch and the undo points / fast-forwards that follow
  it, which the next fetch never redoes. Tests: `hub-tests` `sync_tests` (real Hub and node; the harness's `Node::drop_link`/`relink`),
  `offline_reconciliation_outcomes`, `hub_client` handshake test. **Not tested:** a real network drop (the tests stop streams and sessions),
  Hub process restart mid-push, the manual sync mode after a reconnect (it keeps waiting for the user, by design).
* **One configuration rule everywhere.** Built-in default < config file < environment < flag < saved in the app, for Hub, node, desktop
  and CLI (`turnout_protocol::layered`, `docs/CONFIG.md`). Option `x` = file key `x` = `TURNOUT_X` = `--x`; tests check every option's
  names. The Hub got a config file (`$XDG_CONFIG_HOME/turnout/hub.toml`, `TURNOUT_HUB_CONFIG`) and an XDG data dir by default
  (`$XDG_DATA_HOME/turnout/hub`, was `/var/lib/turnout`); the node a `node.toml` beside `settings.json` (`TURNOUT_NODE_CONFIG`); options without a
  flag (`fc_*`, `oci_*`, `lsp_*`, `harness_cmd_*`) are read through `config::var` only. Renamed: `DATABASE_URL` → `TURNOUT_DATABASE_URL`,
  `GITHUB_TOKEN` → `TURNOUT_GITHUB_TOKEN`, `TURNOUT_BROWSER` → `TURNOUT_BROWSER_PATH`, `TURNOUT_NO_RUNNER`/`TURNOUT_NO_EXECUTOR` →
  `TURNOUT_RUN_CHATS`/`TURNOUT_HOST_SANDBOXES` (on by default; flags `--run-chats off`), Hub flags `--http-addr` etc. → `--hub-http-addr`,
  node flags `--hub`/`--name`/`--browser` → `--hub-endpoint-id`/`--node-name`/`--browser-path`, `turnoutd join --token/--name` →
  `--join-token/--node-name`, CLI `--token` → `--api-token`, `desktop.json` key `node` → `desktop_node`. `turnoutd` now loads `.env` before
  parsing its flags (it didn't for `run`). The Hub's NixOS module writes a `hub.toml` (+ freeform `settings`), the daemon modules take
  `settings` as a `node.toml`, the container reads `/etc/turnout/hub.toml`. **Not tested:** the NixOS VM test (`checks.hub-service`), a
  home-manager switch, the container build, the desktop app with a `node.toml`; an existing `.env` with `GITHUB_TOKEN` is now ignored
  (rename it).
* **Computer use: a screen per chat (`docs/Computer_Use.md`, AGENTS.md §5.19).** A private headless sway (pixman) per chat with its own D-Bus,
  accessibility registry, HOME and Xwayland, started at the agent's first `desktop_*` call; 17 tools speaking Wayland from the daemon (virtual
  pointer/keyboard with its own Unicode keymap, `ext-image-copy-capture` screenshots, data-control clipboard), sway IPC for windows and AT-SPI over
  zbus for a tree with refs and diffs like the browser's. wayvnc relayed over the `Vnc` stream (input only while taken over), noVNC panel in the chat
  (lazy), `TURNOUT_VNC_PORT` removed, display variables stripped from every chat process. Nix `turnout-desktop-tools`, module option `screens`,
  dev shell, guest bootstrap. Tested live with sway 1.12 and a GTK3 app (`yad`). **Not tested:** the panel against a real Hub and browser,
  take-over input end to end, Qt/GTK4/Electron/Tauri trees, X11 apps, `isolate_network` with a screen, a sandbox guest, the Nix modules.
  Not built: `desktop_record`, `marks`, per-window capture, node settings (env vars instead), socket activation.
* **Faster tests.** Measured with 4 test threads / 4 vitest workers on a busy machine: Rust 50.0 s -> 29.5 s (sum of test times
  189 s -> 112 s), vitest 21.3 s -> 7.2 s. Causes fixed in the product: a page with a cross-site iframe made every browser action wait
  2 s for 10 s (the iframe's document request finishes in its own session: now dropped when the iframe attaches; the real-browser test 21 s ->
  5 s); stopping a chat's network always waited out the 3 s grace (its helper is a zombie until reaped: `netns::running`), and a chat that
  comes back at once retries while the old pasta's connections close; the node's `local_cache.db` syncs at checkpoints (WAL `NORMAL`) with a
  30 s busy timeout (was every commit, 5 s: `database is locked` under disk load; the Hub's timeout is 30 s too). Tests: scripted agents wait
  for a file instead of `sleep 2`, servers are reaped at once, long scenarios split (cleanup, history), smaller pictures, no ssh to github,
  join tests skip executor detection; `make test` runs Rust and web at once; bins without tests and the CAS test files build one binary
  less each; vitest `vmThreads`. Few tests were garbage: one desktop serde test deleted; no duplicates found worth merging.
  **Not tested:** the `database is locked` flake was not reproduced (CPU load alone didn't), so the fix is from the cause in the code.

* **Chat titles and renaming.** A chat's title is no longer only the cut-down first message: the user's own name wins, then the agent's
  `session_info_update` title, then a one-shot helper's title written after the first message (same machinery as commit messages), then the
  placeholder (`blocks.title_source`, migration 0043; AGENTS.md §5.6). `git_agent` / `GitAgent` became `helper_agent` / `HelperAgent` ("Agent for
  small jobs": commit messages and chat titles). Rename from the chat's menu, a double click on its title and the timeline's chat menu. Others
  (one line each): Claude Code summarises the first message with a small model into a 3 to 7 word title; OpenCode has a hidden title agent (small model);
  Zed and ACP have `session_info_update`. **Not tested:** which of our eight agents really send `session_info_update` (none driven for it), a real
  one-shot title from a live agent, the sidebar (no context menu, so no rename there).

* **Language servers ship with the node.** `nix/packages.nix` builds `turnout-language-servers` (rust-analyzer, typescript-language-server +
  typescript, pyright, gopls, nil, vscode-langservers-extracted, yaml, taplo, bash, lua, zls; ~760 MB closure, mostly shared Node.js; not clangd
  or marksman for size) and the `turnoutd` and desktop wrappers set `TURNOUT_LSP_PATH` to it (`--set-default`). The daemon searches the folder's
  Nix environment, then `PATH`, then `TURNOUT_LSP_PATH` (`lsp/mod.rs::search_path`, also the server's own `PATH` so typescript-language-server
  finds tsserver), so a repo's or the user's server wins. Module option `daemon.languageServers` (shared by NixOS and home-manager) sets it for
  the service and, as a session variable, for the app's in-process node; the default gives the same store path as the package. `turnoutd join`
  passes the variable on to its service. The dev shell has the same list. **Not tested:** the desktop package built and run (only `turnoutd`'s
  wrapper and the modules' evaluation), a NixOS or home-manager switch with the option, macOS (no Nix download plan yet), aarch64.

* **Code page: language servers that answer, and VS Code's completion.** Audit of the whole path (editor → `/projects/{id}/lsp` → Hub →
  `StreamHeader::Lsp` → node → server) on a real branch: it worked wherever a server was found. Why there was no autocomplete: the node had no
  server for the files looked at (TEstRepo is JavaScript and Python; only rust-analyzer and nil were on PATH, and no repo declared any), so the
  status bar said "No language server" and completion fell back to the file's words; a branch no node holds can't reach one at all (and said
  "No language server" too, now "Language server unavailable"); completion had no icons and no documentation (the library only shows docs a
  list carries; rust-analyzer and TypeScript send them on `completionItem/resolve`), and TypeScript's auto-imports never came (also only on
  resolve). Now: the dev shell carries rust-analyzer, typescript-language-server + typescript, nil, vscode-langservers-extracted and taplo;
  completion has codicons per kind, the chosen item's signature and docs beside it (resolved when chosen, sanitized), extra edits on accept;
  hover cards, signature help and problems restyled (wavy lines, a count in the status bar, F8, Mod-Shift-M panel); tabs get a hover fill.
  Checked in the browser (dev Hub + node, a clone of this repo as a project) for Rust (completion with std docs, hover, signature, diagnostics,
  definition) and TypeScript (completion, hover, signature help, diagnostics, Shift-Alt-F formatting, an auto-import added on accept) in light
  and dark. **Not tested:** nil/JSON/CSS/HTML/TOML servers in the page (only that the dev shell has them), the desktop app (only the browser),
  phones (completion stays off on touch as before), this repo's own checkout with its TypeScript 7 `node_modules` (a clone without them was used).

* **Timeline forks: review and fixes.** A finished chat on the parent just before the commit a branch leaves from was cut at the fork
  down to an empty box (TEstRepo: "create a test node.js app" ten minutes before `dc1aea5`, 44–51 px at the zooms that fit, only its mark).
  Now the walk treats a fork like a next chat on the parent: it comes after the room a finished sheet keeps before one (`ROOM.next`), so the
  stretch widens, the commit mark and the fork move together and the sheet keeps its title; the layout never cuts below that room. Chats
  still going on are not moved or cut. Also fixed: a parent's chat starting right after a commit covered the bundle's bends (it now starts
  once they have turned away); the sheet cut used the fork's place before it moved to its mark; inside a gathered mark the fork left the
  mark's middle instead of its commit (now `placeCommits` gives each commit's place); `fitZoom` could return a zoom that doesn't fit (or not
  the furthest one) where bends' smallest sizes are most of the room (now bisects after the quick steps); a new branch nearest its parent
  was put below its siblings on a live page, its fork crossing them, until a reload (kept rows now give way when they would cross more
  rails than the tree's order). Each has a test in `forks.test.ts` / `graph.test.ts`. Checked in the browser with the saved TEstRepo data,
  light and dark, at the fitting zoom on 1440 and 1000 px and zoomed in. **Not tested in a browser:** the new-branch reorder and the gathered
  mark (unit tests only); a 55-branch bundle still spreads past `ROOM.bundle` (2.5 px floor between tracks), scaled down by the nearest row.

* **Timeline forks like a transit map.** Branches made from one commit didn't leave from it: a fork was placed by the branch's own start
  (creation, first chat), which the walk pushed right by each earlier sibling's chat room, and its S-curve began a fixed 40 px before that, so
  five branches from one commit left main at five places around the commit; their curves, all one width whatever the drop, crossed each other
  and the rows between, and the far ones turned into hairlines (`forkCrosses` counted the siblings' rails). Now the model finds the commit a
  branch was made from in the loaded commits (`ModelLane.base`), starts the line there, and the layout leaves from the middle of that commit's
  mark; siblings run as parallel tracks round one corner (concentric quarter circles, evenly apart) and turn into their rows nearest first with
  one radius; merges, passing loops, twigs and the composer stub use the same elbow. Rows follow the branch tree, newest child nearest its
  parent, so forks don't cross lines (the 55-branch test now has no crossing at all); a parent's sheet stops before a fork; `fitZoom` iterates
  because bends keep a smallest size. Checked in the browser on the dev Hub's five `app/*` branches (saved and replayed) plus a made-up mix
  (two branches from an older commit, one off a branch) in light and dark, desktop and phone, two zooms. **Not tested in a browser:** zooms far
  out (only unit tests, as the test project fits at the starting zoom), branches above their parent, merges back with real data, and a base
  commit gathered into a counted mark (the fork leaves the mark's middle).

* **Chat page without its second bar.** The user's call: the Chat/Terminal tab bar and the context row under the top bar are gone.
  Chat, Terminal and Code are the first entries of the branch dropdown (`BranchSwitcher`); the chat's facts (status, browser, ports,
  uncommitted, Commit, PR, "6 files +411 −0", all in words as before) moved into the top bar before Settle/⋯ (phone: the row under the bar,
  after the branch); the node picker moved into the message bar (`NodePicker`). An earlier redesign that cut the bar's words ("+411", "◌ 1",
  icon-only ports and browser) was reverted: it dropped information the user wants. Checked in light and dark on desktop (1440) and phone
  (390). **Not tested:** the approval badge the Terminal tab used to carry (the approval banner still shows on the terminal), a very long chat
  title with every fact present on a narrow desktop window.

* **Effort for git work.** Settings → Hub → Agent for git work has an Effort picker next to Agent and Model (`GitAgent.effort`, sent as
  `HubRequest::SuggestCommitMessage.effort`). Empty = the agent's least effort, as before; a step goes with any agent, automatic included, and
  the node takes the agent's nearest step (`oneshot.rs::effort_choice`, the same rule as chats). With a chosen agent the picker lists that
  agent's steps and is disabled for agents without one (Kimi, Copilot, Qwen). **Not tested:** a real agent writing a commit message at a
  higher effort (only the choice of config value is unit-tested, and the Hub test checks the request carries it).

* **Builds stopped rebuilding half the dependencies.** `nix develop` (desktop builds, `make app`, `make dev-desktop`) exports `CC=gcc`,
  `CXX=g++`, `AR=ar` and `SOURCE_DATE_EPOCH`; a plain shell (`make test`, `make lint`, agents, rust-analyzer) has none of them. `ring`,
  `blake3` and `libsqlite3-sys` watch those variables (the `cc` crate), so each switch reran their build scripts and recompiled rustls,
  reqwest, iroh, axum, sqlx and our crates (about 20 s for `cargo build`, again for clippy and the test build). `.cargo/config.toml` now
  forces the same values for every cargo (`[env]`, the values `cc` picks when they're unset). Checked: `cargo build`, nextest `--no-run`,
  clippy, the bindings example, `nix develop -c cargo build` and `nix develop -c cargo build --workspace` in turns all finish with nothing to
  compile; a build with `CC=gcc` in the environment no longer reruns anything. **Not tested:** macOS, and the Nix package builds
  (they set `CC_<target>`, which the `cc` crate prefers to `CC`, so they should be unaffected).

* **Sandbox families and built-in containers.** Sandbox backends are now **Built-in** (Turnout runs them on one of your computers) or
  **Connected** (the Hub drives an API): `BackendFamily` replaces `BackendDriver` (`SandboxBackend.family`, plus a `description` that is
  honest about isolation), `BuiltInCapability` / `NodeCapabilities.built_in` / `built_in_id` replace the executor names in the API, and the
  unbuilt `docker` kind became `oci`. New built-in type `executor/oci.rs`: Podman (preferred, rootless) or Docker, `TURNOUT_OCI_*` (also
  Nix options `oci.*` in `nix/daemon-options.nix`), one labelled container per sandbox with its own network, limits, `no-new-privileges`,
  `--init`, no host mounts; it runs the same guest bootstrap, now in `turnout_protocol::sandboxes` (`bootstrap_script(guest, GuestStart)`;
  the Git identity travels in `GuestBootstrap`). A Hub on the same computer is reached as `host.containers.internal`. **Tested for real**
  (rootless Podman 5.8 on NixOS): the unit test makes an image offline from the host's `sh`/`sleep`, runs, stops, starts and destroys a
  container and refuses an unlabelled one; by hand, a Hub + `turnoutd` from a scratch folder provisioned a Debian 13 container through the API,
  the guest bootstrapped, joined (relay, then direct), came back after `podman restart` without bootstrapping again, and was destroyed through
  the API. **Not tested:** real Docker (rootful or rootless), Docker's `host.docker.internal`, `TURNOUT_OCI_NETWORK`, macOS (Podman machine),
  a chat run inside a container sandbox, a LAN without internet (from a Podman container the Hub's own LAN address is unreachable, so iroh
  needs the relay or the public address). The redesigned Nodes page shows each built-in type's `description` and labels `oci` "Containers".
  Also fixed a flaky Application test: the node's answer to `StartApp` ("starting") could arrive after its own report that the run
  had ended and overwrite it; the answer now only adds a run the Hub doesn't know yet (`Apps::add`).

* **Nodes page redesigned.** Before: a computer showed up once per job (runner, executor host, route), so `sz-pc` was listed twice and a
  route-only computer sat among "sandbox backends"; a kind the page didn't know (`oci`) rendered as "can't be used:" with no name and would crash
  New sandbox; agent logos in brand colours; "Online" and Drain/Destroy text buttons on every row; a sandbox that never connected looked like one
  starting; the phone's top bar squeezed "Add backend" and "Add node" until the title read "Nod…"; no build per node. Now two lists, **Computers**
  (each once: icon, name, state word, ⋯ menu; one line of facts with OS, screen, "Direct, 2 ms", build; ink agent logos; running chats; "Route for
  homelab"; its **built-in** sandbox types, Firecracker microVMs and containers or any kind a daemon reports, with their sandboxes) and **Connected**
  (Incus/Proxmox, Test/Change/New sandbox, sandboxes under them). Drain now asks first and says it lasts until turnoutd restarts; remove/destroy
  are in the menu. "Add computer" / "Connect" sit at each list's head (not the top bar); empty lists explain themselves; with the Hub gone every
  change is disabled with `NEEDS_HUB`. New icons `IconSandbox`, `IconContainer`, `IconRoute`; DESIGN.md allows kind icons in mixed lists.
  `NodeCapabilities.build` (daemon `BUILD`) is new; `oddBuilds` flags another build than most in amber. Checked in light/dark, desktop/phone
  with mocked data. **Not tested:** a real Hub and nodes, the real OCI executor's kind/detail strings, "This computer" in the desktop app.

* **`turnoutd join`: adding a computer registers a background service instead of "keep this running".** `turnoutd` got verbs (`cli.rs`): `join <hub-url>
  --token T` (or `--api-token`), `status`, `leave [--forget]`, `run` (no verb = run). `join` connects once until the Hub welcomes the node, saves `hub_url`
  (name, roles) in `settings.json`, never a token, and registers `turnoutd run` as a systemd user unit / LaunchAgent with the joining shell's `PATH`
  (`service.rs`); a unit it didn't write (NixOS/home-manager module) is left alone. The web join command (`lib/join.ts::joinCommand`, the one place), the
  CLI's `join-token create` output, daemon log hints, Settings copy for the desktop's `external` node and Install.md say the same; the desktop's login item
  shares `stable_path`. Tested: command-line parsing, unit and plist text, install/remove/module detection with a recording `systemctl`, and `join`/`leave`/
  `status` against a real Hub (`join_tests`, temp folders, no real service). Not tested: real `systemctl --user` / `launchctl` runs, macOS, a join from
  another machine over a relay, lingering after logout, the Nodes page by eye.

* **A branch glyph before every branch name.** Timeline lane labels and the read-out, the sidebar's second line, the branch pickers' options,
  the subagent list, Projects, Branches/clean-up/merge rows, the commit dialog, Tries and artifact bylines showed bare mono names; only a few places had
  the glyph, at different sizes (10 to 13px). The glyph was redrawn (two tips and a curve that meets the lower one; same 24px grid and stroke) and one
  `components/BranchName.tsx` (glyph + mono name; truncating in a row, `inline` in a sentence, `color` = lane colour on the timeline) is now the way;
  `Ref` in the graph dialogs, `PageBranch`, `branchOptions` and `StepLine` use it. A branch option with uncommitted files now shows the branch glyph and says
  so in its hint, instead of the uncommitted mark as its icon. Not done: the Application and Nodes pages (redesigned in parallel; they should use
  `BranchName` too). **Not tested:** WebKitGTK and Safari by eye, fractional scales, a real Hub (mocked API screenshots only).

* **Application tab redesigned as a run panel, with icons.** Before: a loose list where every command looked alike, the state sat far right as "Running 1h
  ago", ports read ":20010 node" (the process, easily taken for a Turnout node), the output was a grey box under a faint `$` line, all actions were
  text, the empty state was a bare snippet, on a phone the actions fell to a line of their own. Now (`features/apps/`, user's call to allow icons on
  this page, DESIGN.md "The Run Panel Exception"): per branch a header with what runs ("2 running, 1 failed") and "Runs on" with a server icon; each
  command is a line with chevron, kind icon (service / task), name and description, a state column like the chat marks (busy bar "Running for 1h 2m"
  counting up, red cross "Failed, exit 1", green check "Done" for a passed task, grey dot otherwise) and Start / Stop / Run again with icons, Restart and
  Remove icon-only; "Open :20010" with the page's title and a globe, other ports with a plug; the output opens in a terminal-like pane (JetBrains Mono,
  command line and copy on top, failure lines red, "Latest" when scrolled up); the empty state explains services and tasks, has the snippet with Copy and
  "Ask an agent to add them". New icons `IconService`, `IconTask`, `IconPlug`, `IconRestart`; pure `runMark`, `runWhen`, `branchSummary`, `errorLine`
  (tested); dead `chatPorts`, `cliLine`, `branchBusy` removed. Checked by eye with mocked API data (Playwright, light/dark, 1360px and 390px@2x, zero,
  one and several commands). **Not tested:** against a real Hub and node (live output, starting and moving), offline by eye, the desktop app's WebKitGTK.

* **Chat marks, third try: a small grey dot for quiet chats.** The empty slot of the second try felt like something missing. Answered, stopped,
  queued and not started chats now show a 6px round dot in `faint` (round, so it is never the amber needs-you square even without colour); the
  collapsed sidebar shows it too instead of the agent's logo. Working, needs you and failed are unchanged. Checked by tests only, not by eye.

* **Computer use planned (`docs/Computer_Use.md`), nothing built.** Research of 2026-12-19: computer-use tools across vendors and open agents,
  benchmarks, accessibility APIs; headless Wayland compositors run on this machine (sway, labwc, cage, Weston, KWin, Mutter: start time, memory,
  protocols), wayvnc, AT-SPI in a private session, bubblewrap isolation; a survey of Turnout's browser, VNC and per-chat pieces. Decision: a sway
  (pixman) screen per chat, on by default, with private D-Bus/accessibility buses; `desktop_*` tools with the AT-SPI tree and refs first and pixels
  second; wayvnc relayed by the daemon (input only while the user has taken over) to noVNC. Not tested: our own Wayland client, noVNC through the Hub,
  Tauri/WebKitGTK trees, GPU in sandboxes, macOS.

* **Chat marks, second try: only what deserves a look has one.** The check of the last try (below) was a mistake: a check says approved, passed,
  verified or a ticked box, and an answered chat is none of those, it is simply the agent's turn being over and the user's coming; it also collided with CI's
  green check and with check runs. Six systems were compared in the real sidebar, family list, chat header and timeline (mocked data, light and dark, 1x and
  2x): no mark when idle, the agent's logo as the idle mark (busy, a column of avatars, and the logo already sits on the second line), a small grey square
  (the needs-you shape again, only by colour: fails colour blindness, reads as a bullet), the age in the slot (repeats the time on the right and misaligns
  titles), a vertical "buffer stop" (a pipe, a cursor, a stripe). Chosen: `StatusMark` draws only the moving bar (working), the amber square (needs you) and
  the red cross (failed) (`status.tsx::marked`); answered, stopped, queued and not started are the empty slot, with a word where there is room ("Queued",
  "Planned", "Blocked" instead of the time in the sidebar; "Answered", "Stopped" in the header via `StatusDot`, which drops the slot before a word; the family
  list says "Stopped"; sheets already did). The open square is gone too (a checkbox). `STATUS_LABEL.completed` is "Answered". The collapsed sidebar shows a
  quiet chat's agent logo in `ghost`, its only handle. The native subagent line on the chat track uses the track's own tool-call tick again; `CiMark` keeps the
  check and cross; title ink by status and the settle eye-off stay. **Not tested:** fractional scales by eye, a real Hub, Safari and WebKitGTK.

* **Application tab follow-up**: agents in `Auto` may start any command (the "only as committed" check was theatre: they run commands with their shell
  anyway); `Ask`, reviewers and Plan/Review still can't. A node never restarts a command: running ones are noted in `<state_dir>/apps/<run>` (process
  group) and a daemon's start stops what a dead one left, if the group still carries that `TURNOUT_RUN_ID`. **Not tested:** a real crash of `turnoutd`, macOS.

* **Application tab**: `[[commands]]` in `.turnout.toml` (name, run, kind service/task, cwd, env, port, node, description) run in the background from `#/projects/:id/app`,
  from `turnout apps run|list|stop|restart|forget|logs` and from agents' tools (`apps`, `app_start`, `app_stop`, `app_logs`). A run is owned like a chat
  (`RunId::owner()` as a `BlockId`), so it gets a port block (`$PORT`, `$API_PORT`, ...), the folder's Nix environment, `setup_cmd` once, its own process group, and its
  ports are found by the same scan; output is one merged stream with escapes stripped, a 128 KiB ring on node and Hub, live over `ServerEvent::AppOutput`. Memory only,
  fenced to the node that holds the branch, forgotten on disconnect. Node choice: the branch's node, else the request's, the remembered one (`app_nodes`, migration 0042),
  the command's `node`, any computer; another node than the branch's = a move (409 `branch_elsewhere`, then `move_branch`), only when nothing uses the branch,
  which stops what ran there. Previews (`<port>-<branch>.<project>.<domain>`) reach a run's ports. Agent starts are policy-checked (refused for review/plan steps and
  `Ask` chats; in `Auto` only committed commands). Gates: `make lint test`. Verified live (Hub + two `turnoutd` + headless Chromium over puppeteer-core, light, dark and
  phone width): start, output, port link, move between two nodes. Tests: protocol (config, ring, escapes), daemon (`runner/apps/tests.rs` with real processes),
  Hub (`apps.rs`, `scheduler/apps.rs::place`, `db/apps.rs`), integration `hub-tests/.../apps_tests.rs` (two real nodes: run, restart, move, preview through the Hub,
  stop a port, forget on node loss), vitest (`lib/apps.test.ts`, reducer).
  **Not tested:** a daemon that restarts while a run lives (its processes are orphans; the new daemon doesn't know them), `isolate_network` runs, a flake's real Nix
  environment for a run (shared `nixenv` code, no test), macOS, sandboxes as targets (placement rules are unit-tested only), the move's confirm dialog by click
  (only the API answer), an agent actually calling the tools (policy and tool code unit-tested only), the desktop app, offline snapshot display.

* **Language servers in the Code tab**: files of a branch get diagnostics (underline + gutter mark), hover, go to definition (F12, Ctrl/Cmd-click, opens the
  workbench tab), completion and signature help from the real language server, found in the folder's Nix environment, else on the node's `PATH`, and
  never installed (rust-analyzer, typescript-language-server/vtsls, gopls, pyright/basedpyright/pylsp, clangd, nixd/nil, zls, lua-language-server,
  bash-language-server, vscode-json/css/html servers, yaml-language-server, taplo, marksman). New `StreamHeader::Lsp`, WebSocket route
  `/projects/{id}/lsp`, daemon `runner/lsp/` (shared server per folder and kind, request multiplexing, idle stop), web `features/code/lsp/` with
  `@codemirror/lsp-client` + `@codemirror/lint` (lazy with the editor: Editor chunk 72 KB min). JSON/CSS/HTML/YAML get grammar syntax errors while no
  server answers. Status bar says which server runs or why none does. Deps change `pnpm-lock.yaml`; `pnpmDeps` hash updated (`nix build .#turnout-web`).
  Verified live (Hub + turnoutd + headless Chromium over CDP): rust-analyzer on a cargo project (2 diagnostics, hover with docs, Ctrl-click into another
  file), "Built-in checks" for JSON/CSS with no server installed. Daemon, mux, session and client unit tests; Hub integration test with a `sh` fake server.
  **Not tested:** servers other than rust-analyzer (their commands and arguments come from documentation, not a run), a flake's dev shell supplying the
  server (the Nix path is the shared `nixenv` code, no test with a real flake), a sandbox node, two windows on one branch in a real browser (only the
  mux in unit tests), the desktop app, phones. Not built: rename and find references (they need other files open in the workspace), jumping to files
  outside the branch (toolchain sources: says "Not in this branch"), `didChangeWatchedFiles`. Side effect: a server may write into the folder
  (rust-analyzer made `target/` and `Cargo.lock`, which show as uncommitted).

* **Terminal feels native** (Ghostty/Konsole): the pane's xterm moved to `features/blocks/terminal/open.ts` + pure `lib/terminal.ts`. WebGL renderer
  (lazy `@xterm/addon-webgl`, DOM fallback on failure or context loss) with `customGlyphs`, so powerline segments and rounded caps join with no seams;
  Unicode 15 graphemes (`@xterm/addon-unicode-graphemes`), web links (Ctrl/Cmd+click, tap on touch), `lineHeight` 1, block cursor that blinks and goes
  hollow when unfocused, 10 000 lines, no transparent canvas. Padding moved onto `.xterm` (it was on the parent, which FitAddon does not subtract: partial
  rows and columns). Fonts: the old stack named `JetBrainsMono Nerd Font` (the two-cell icon flavour: icons overlapped the next character) and a
  JetBrains Mono family name that the bundled font never had; now the user's one-cell `… Nerd Font Mono`, then bundled JetBrains Mono, then a bundled
  `Symbols Nerd Font Mono` (1.1 MB woff2, all private-use ranges, MIT; loaded only with the terminal and waited for before the first measure). Palette:
  saturated One-Dark-like dark and darkened light, every colour 4.5:1 on the page (tested); bold is bright. Keys: Ctrl+Shift+C/V, Ctrl/Shift+Insert,
  right click copies a selection else pastes. New deps change `pnpm-lock.yaml`; the `pnpmDeps` hash in `nix/packages.nix` is updated (`nix build .#turnout-hub` passes).
  **Not tested:** the real desktop app (WebKitGTK with a GPU: Playwright's WebKit and SwiftShader were used), fractional scaling on KDE Wayland, copy-on-select
  (not built), real programs (vim, tmux, htop) over the PTY, the DOM fallback after a real context loss.

* **Agent and model for git work, Settings search**: Settings → Hub chooses which agent and model write commit messages and split changes into
  commits (`HubSettings.git_agent`, `PATCH /settings`, honoured in `suggest_commit` and passed to the daemon's one-shot as
  `SuggestCommitMessage.model`). The model list per agent comes from the nodes (`DaemonEvent::Models` from `session/new`, table `agent_models`,
  `GET /agent-models`); the field also takes any typed name. Settings got a sticky bar with underlined section tabs and a search over every
  setting (static index, jumps to the setting and tints it), shared section/row primitives (`settings/parts.tsx`), a sticky Save bar while a
  form is dirty, and the Hub/This computer code split into `HubSettings.tsx`/`LocalSettings.tsx`. Checked visually in headless Chromium against a
  real Hub, light and dark, desktop and 390 px phone. **Not tested:** a commit message from a real agent with a chosen model (only the scripted
  agent), the desktop app's "This computer" tab with the new layout (jsdom only), a real phone, the datalist suggestions on iOS Safari.

* **One place for the branch** (`PageBranch`): the branch a page is about was in three different spots (the Code page's bottom status bar, and on a phone the explorer's top line; a chat's
  context row between status and node; the New chat page's message bar). It is now one component in one place: right after the project in the top bar, in the phone shell a row under the bar;
  a switcher where the page can change it, plain text with a reason where it can't (a reconciling chat). The version (Local/Origin) stays in the Code status bar. Timeline and Artifacts
  show no single branch and leave it empty. Checked in Chromium against a real Hub, light and dark, wide, 800 px and phone width. **Not tested:** the desktop window's own title bar (Tauri; window
  buttons left and right, Linux and macOS), touch, Safari, branch names far beyond truncation.

* **Chat marks, and chats told apart**: the dash for done/stopped read as a minus or a button (and the working mark's track looked like one too). Now a chat that
  has ended is a line drawing, `status.tsx::EndMark`: a grey **check** (completed: the agent has answered) or a red **cross** (failed), both on whole screen pixels via
  `lib/pixels.ts`; what is not going on is the **open square** (planned, blocked, queued, **stopped**, which no longer claims to be done); needs-you stays the amber filled
  square and working the shunting bar. The native subagent's tick and `CiMark` use the same check/cross. The Settle button was a check too and is now the eye-off of the
  toolbar's "hide settled". Tool-call ticks on the chat track keep their short rule: it is part of the track, not the state of a chat. Chats differ by ink
  (`format.ts::inInk`: working, queued, needs you and failed are ink, finished or not begun are grey, in the sidebar and on timeline sheets; the family list already did
  this) and by agent (a quiet logo under the time in the sidebar; on sheets from 260px, in ink, no brand colour; a stopped sheet says "Stopped"). Not done: the step is not on a
  chat (`Block` has none), so it could not tell chats apart. **Not tested:** fractional scales (1.25, 1.5) by eye (the pixel maths is the same as the rails'), a real Hub (checked
  with mocked API data in Chromium, light and dark, desktop and 390px phone), the check on Safari and WebKitGTK.

* **Cursor agent removed**: `HarnessKind::Cursor` (`cursor-agent acp`) is deprecated, so its variant, command, `cursor_login`, `CURSOR_*` variables, config paths, credentials preset, logo and
  catalog entry are gone, and with it the "no instruction file" special case in `profile.rs`. Existing rows with harness `cursor` are not migrated (their chats fail to read as an unknown harness).
  **Not tested:** an old `.dev` database that still holds a `cursor` chat.

* **Commands in the background**: Claude's adapter tells only JetBrains AIR clients about background tasks, so a `run_in_background` command was one
  finished line while it ran on. The daemon now spots it (a completed terminal call without `terminal_exit`, `run_in_background` or the "running in
  background" text; `stream.rs::backgrounded`), keeps the call at status `background`, follows Claude's output file every second as `LivePart::Background`
  (kept by Hub and web after the turn, like a check) and ends the call at the adapter's later `terminal_exit`, or when the session closes. The chat line
  shows "In background" with live output. Claude's own turn after such a command ends (no prompt) is stored at its result (`usage_update` with a cost)
  instead of with the next prompt. Checked against claude-agent-acp 0.117.1 directly. **Not tested:** a real chat in the app, subagents' background
  commands (not followed), Monitor and other task kinds, stopping a background command from Turnout (no way without the AIR extension).

* **Flaky tests under load**: Send now put what the agent said before taking the message into the new message (or everything into the old one): the
  split is now made in the answer's ordered callback (`acp.rs::steer`). Tests that listen on chat ports take their own port blocks (`real::BROWSER_BLOCK`,
  `NETNS_BLOCK`); daemon git retries a locked config (in English messages) and `ensure_origin` writes it only on change. **Not tested:** the full suite under load after the last change.

* **Packaging**: the flake exports `turnout-hub` (web UI inside), `turnoutd`, `turnout`, `turnout-desktop` built from its own source (rolling, no
  releases; `TURNOUT_COMMIT` from the flake rev), `nixosModules.{hub,desktop}` and `homeManagerModules.desktop` (hardened Hub service with an
  `environmentFile`; `turnoutd` as a systemd user service, which sets the app to `TURNOUT_DESKTOP_NODE=external`). `Containerfile` (non-root, tini,
  digest-pinned) + `compose.yaml`; `docs/Install.md`. The Hub's database defaults to `<data dir>/hub.db`; the unused `.sqlx/` target is gone (builds make a
  DB from the migrations). Tested: four Nix builds, `nix flake check`, a NixOS VM test of the Hub, podman build + run + graceful stop. **Not tested:** the
  desktop app from Nix on a real display, `turnoutd` as a user service, aarch64, the Nix-built `turnoutd` in non-Nix guests (glibc from Nix).

* **Desktop and its node**: the app decides every 5 s which node to use (`daemon/src/attach.rs`, pure `decide`): modes `auto` / `external` / `off`
  (`desktop.json`, `TURNOUT_DESKTOP_NODE`); finds a starting or relocated `turnoutd` through `daemon.lock` (pid, socket, build), takes over when it dies,
  never starts a second; says which node it uses (pid, folder, build, problems) in the tray and Settings → This computer. App settings `close_to_tray`,
  `start_hidden`, `autostart` (a login item it writes); one app per runtime dir; SIGTERM/SIGHUP quit cleanly. Checked: 11 scenarios under Xvfb. **Not
  tested:** macOS/launchd, the real tray and logout, a systemd user service.

* **Phone and PWA**: the shell follows the visual viewport (`lib/viewport.ts`), only `main` scrolls, no horizontal overflow at 320 px, safe areas, the tab
  bar hides behind the keyboard, landscape gets the phone shell; menus and dialogs are bottom sheets, 44 px targets, long press opens the timeline's chat
  menu (iOS too), Return makes a new line on phones. PWA: PNG + maskable icons, Apple meta, light/dark theme-color, a service worker that drops old builds;
  an open app reloads onto a new build (`lib/freshness.ts`). Checked in Chromium and WebKit (Playwright) at four sizes, light and dark. **Not tested:** a
  real phone and keyboard, home-screen install, Safari itself.

* **Nix environment on computers**: `.turnout.toml` `[env]` (`flake`, `packages`, `nixpkgs`, `nix = false`; automatic with `flake.nix` or `.envrc` `use
  flake`). The runner makes `nix print-dev-env` in the background before the first prompt (a note with progress), caches it by the defining files, and
  gives it to the agent, terminals, setup, check and processes; never installs anything; on failure says why and uses the plain environment
  (`runner/nixenv.rs`). **Not tested:** `packages` in a Hub test, macOS, sandboxes, a flake changing mid-chat, pruning old profiles.

* **Browser for agents, context and fidelity**: actions return a diff (`+`/`-`/`~` under their element) instead of a whole snapshot, a snapshot only for a new
  page; snapshots are 12 KB by default with `ref`/`find`/`interactive`/`full`, stable short refs, no stray or repeated text, links inline in prose (`[text](eN)`).
  Iframes (also cross-site) with working refs; clickable divs get refs; `dialog` on actions (accept, dismiss, prompt text); full phone emulation (UA + client
  hints, taps, reload) and clean undo; eval keeps what JSON loses; screenshots are JPEG sized for models (element and full page). Wikipedia: a section toggle
  went from up to 40 KB to 426 bytes. **Not tested:** nested cross-site iframes, transformed iframes, whether each ACP agent passes JPEG to its model, the
  live view in phone mode, macOS.

* **Images audit**: agent images and `show` survive an offline Hub (`keep_or_later`, uploaded later); subagent tool-call images keep their blob; attached
  images go to agents as png/jpeg/gif/webp only, shrunk to 1568 px and re-encoded when smaller (`media::for_model`, `image` crate, decoders only); the chat
  says when a picture can't be drawn. **Not tested:** live agents, offline end to end, the subagent image path, light/dark in a browser.

* **Ports visible**: the feature worked end to end (verified with a real Hub, node and a scripted agent serving `$PORT`, previews included) but the chat
  header showed nothing unless a port listened. It now always shows `Ports :20000–20009` (or what listens), with a panel for the block, its variables and
  listeners. **Not tested:** the desktop localhost link, a network per chat, macOS, phone, `turnout forward` live.

* **Settle from the timeline**: right-click or long-press any chat opens Open chat / Settle chat / Bring back at any sheet width; `S` settles the chat the
  arrow keys are at; the read-out hints at both. Same `store/settled.ts` as the sidebar. Checked in headless Chromium, light and dark, 231 and 142 px sheets.
  **Not tested:** iOS long-press (no contextmenu there), tiny zoomed-out marks.

* **A network of its own per chat** (opt-in `isolate_network`, Linux): bubblewrap + pasta give each chat its own loopback, so hard-coded ports
  (3000, 5173) no longer collide; its block is forwarded 1:1, a port outside it is reachable on a free block port (":20018 → 3000"); stopping the chat
  stops everything in its network. Settings → This computer has the switch and says why it is unavailable. Verified for real (pasta from
  `nix shell nixpkgs#passt`): two chats on 127.0.0.1:3000, stdio, a PTY, kill by group, re-made networks, and a Hub + node + scripted ACP agent that
  reaches the tool server from inside. **Not tested:** a real agent CLI inside, the desktop window, a host whose resolver is on loopback (only the
  `resolv.conf` rewrite is unit-tested), older pasta without `--host-lo-to-ns-lo`.

* **Steps are data, not pasted text**: choosing Plan/Build/Review (or Fix, a review's problems) no longer puts an instruction into the text box; the step
  carries what it works from (plan, base, problems) and the Hub writes its brief (`scheduler/steps.rs`, `SessionPayload::StepBrief`), shown closed under the
  message. Results sit on the track with the next move (Build this plan → Review → Fix these), also offered in the empty message bar. **Not tested:** real
  agents with the new briefs, the desktop window, a phone.

* **Slash commands**: `/` in a message bar lists Turnout's commands (`/clear`, `/plan` `/build` `/review`, `/stop`, `/agent`, `/effort`) and the agent's own
  (what it advertises over ACP, kept on the Hub per node and agent, so idle chats, new chats and the offline cache have the list). `/clear` records a marker and the agent starts over
  with a new session. Verified live with `claude-agent-acp` through a Hub + node (69 commands, `/context` runs as a command, `/clear` then `/context` made a fresh session) and in Chromium,
  light and dark. **Not tested:** commands of Codex, Kimi, Copilot, Grok, Qwen (not installed), touch, the desktop window.

* **Merged is not over; archive is a choice**: merging a branch no longer ends it (no `merged` chat status, no read-only chats, the line goes on and a second
  merge draws a second curve); archiving is its own action (menu, merge dialog option, CLI, agent tools) that hides without deleting and undoes itself when work
  comes back. Old `merged` chats became `completed` (migration 0038). **Not tested:** the screen in light and dark (checked by tests only), real agents calling the tools.

* **Offline first**: the desktop app bundles its own UI (no start page, nothing loaded from the Hub) and opens without a Hub; it reads
  this computer's projects, branch folders (files, diffs, commits), artifacts and chats through the daemon (`local` IPC, chats cached
  in `local_cache.db`). Browsers keep every answer in IndexedDB and the service worker keeps the shell. One quiet top-bar line says
  so, controls that need the Hub are greyed, drafts survive, and the UI switches back by itself when the Hub answers. Fixed: the
  service worker never served its cached scripts (CORS `Vary: origin`). Verified live: the desktop app under Xvfb (Hub down from the
  start, Hub started mid-session → sign-in, Hub killed → chat, timeline, code, artifacts from the folders; light and dark) and
  Chromium (Hub killed after the first load, reload, back without a reload). **Not tested:** macOS window, a phone, offline hand edits
  (not built: files are read-only offline).

* **iroh on a LAN**: nodes dialed the Hub's id with no addresses unless they shared its computer, so a LAN node always started through an n0
  relay and never connected without the internet; and at 100 open streams per connection (iroh's default) the next PTY, preview connection
  or forward waited. Now `/health` serves the Hub's live direct addresses and nodes dial them (direct from the first packet, LAN-only works),
  streams go to 1024, path changes are logged and the Nodes page says "Direct, 2 ms" / "Through a relay, 48 ms" (`GET /nodes/links`),
  `TURNOUT_HUB_IROH_PORT` binds IPv6 too. Measured with a Hub and a node in two Incus containers, internet on and blocked (numbers in §5
  "iroh paths"). **Not tested:** two physical machines on Wi-Fi, a real laptop sleep, a Hub whose own IP changes, IPv6-only networks.

* **Sandbox backends**: Incus and Proxmox moved from the daemon into the Hub, configured in the app with sealed secrets, reached directly or
  through a computer that forwards bytes only to configured targets; Firecracker stays on nodes as an executor; one `SandboxBackend` trait;
  guests download `turnoutd` from the Hub with their join token. "Provider" role gone (`--no-executor`, `host_sandboxes`). Tested against a fake
  Incus (unix socket and TCP, direct and through a real node). **Not tested:** a real Incus, Proxmox or Firecracker host, TLS client
  certificates, the guest bootstrap in a real VM.

* **Faster builds, all tests green on macOS and Linux**: cold `cargo build --all-targets` 129 s → 58 s (CPU 889 → ~310 s), test builds after an
  edit 15–25 % faster. Dependencies unoptimized (BLAKE3 excepted) and never stripped; aws-lc and the second reqwest gone (reqwest 0.13 on
  iroh's ring provider via `tls::http()`, own Incus socket lookup instead of `incus-client`); the Hub's 8 integration-test binaries are one
  (`crates/hub-tests`), which also frees the Hub's unit tests from waiting for the daemon; nextest kills hung tests after 3 min. Fixed:
  Nix's `strip` made proc-macro dylibs that macOS 27 refuses; on macOS every scripted-agent test failed or hung (GNU-only `sed \|`) and a
  credentials test counted the system's git helpers; one test needed Python. Tried and dropped: lld on macOS (can't read the macOS 27
  SDK), `-Zthreads` (<0.1 s), optimizing runtime crates only. Verified: `make lint test` on macOS; `make build-rust` + all targets +
  `make test-rust` (443/443) in a Linux container.

* **Tasks, reviewer, Try N×, Reconcile as a step**: Task = Build with goal, check, reviewer and a round limit, a commit per green round, report artifact;
  a hidden reviewer of another agent; Try N× with a compare view; Reconcile steps in any chat, Bring together… for several branches (preview, fewest
  conflicts first, drag a branch onto another), keep up to date with a base. A QA pass ran everything from today live (two nodes, scripted agent,
  Chromium) and fixed renamed branches, lost steps on live sessions, silent restarts and pixel breaks. **Not tested:** real agent accounts, sandboxes,
  the desktop window, a phone; reviewers are read-only by instruction only.

* **Credentials, steps, undo**: one encrypted credential store (presets, Use my login on ask, per-chat private folder, request card, masking; agents'
  logins moved into it); Plan · Build · Review as steps on a plain chat (old kinds and plan mode removed); undo points with Go back to…, push with lease,
  rewritten history on origin, rewind that also puts files back. **Not tested:** any of this live with real agents; screenshots of the new cards and dialogs.

* **Check after every turn, commit button, working with others, crisp pixels**: `check_cmd` runs after each turn and its result is on the chat and the
  lane; Commit with a suggested message (or after this turn); fetch before a chat, "N new commits" with rebase or merge, restack, squash detection, renames,
  tags; lines on whole screen pixels and the desktop app drawn natively at KDE's fractional scales. Fixed: background fetches raced folder deletion.
  **Not tested:** live runs of commit, rename and following a rewritten branch; the desktop window on the real screen (typing, IME, clipboard, two monitors).

* **Artifacts, whiteboard, attachments, questions, git hosts, code page**: one synced artifacts folder per project with a tab that opens plans, Markdown,
  HTML, whiteboards (Excalidraw), Mermaid, media and tables; files attached to messages from disk or the artifacts; agents ask questions and wait (Claude's own
  tool, `ask` for the others); GitLab and Gitea/Forgejo next to GitHub; code page with only the file browser, Material file icons, VS Code fonts and colours.
  Verified with a real Hub, two nodes and a scripted agent (artifacts sync, conflicts, offline edits, questions across a Hub restart), Forgejo in podman,
  Chromium at 1440/390 in both themes. **Not tested:** real agent accounts, sandboxes, PDFs/SVG in a browser, a real GitLab, the desktop window.

* **Conversation you can change, code page with an editor, timeline with zoom, deleting branches, merges that travel**: rewind (edit or delete messages), pins,
  quotes, maths, switching agents without a hand-off; editing by hand under a branch lock; branch and folder clean-up with blob GC; unfinished merges are synced
  with everything Git knows about them. Removed: Preview tab, hand-off dialog, "files changed" lines, settled undo. Chats that the user stops are `stopped`, not
  `failed`. Fixed: a project could take over or delete the user's own folder of the same name in the code root; files weren't followed after a daemon restart; a
  second chat on a branch could restore an old snapshot over fresh work. Plans: `docs/{Git,Artifacts,Credentials,Modes}.md`. Verified live with a Hub, two nodes
  and scripted agents (rewind, switch mid-turn, parallel chats, edit, restart, move, conflict → move → finish → merge, delete) and in Chromium.
  **Not tested:** real agent accounts, sandboxes, GitHub remotes, macOS, the desktop window, a real phone.

* **Own look, light and dark** — `DESIGN.md`: ink interface, colour as information, shapes and words instead of dots and pills, ruled lists instead of
  cards. Approval options carry their kind, so there is one Reject. Rebuild and restart Hub, daemon and desktop together. Checked in Chromium at 1440 and
  390 px in both themes, with contrast and tap targets measured. **Not tested:** light mode in the desktop window, a permission request from a real agent.

* **XDG paths** — the daemon and desktop app follow the XDG base directories instead of `~/.turnout` (no migration: unreleased); sandbox socket in
  `/run/turnout`, jailer default `/var/lib/turnout/jailer`. Also fixed: the UI stayed black on macOS (`Diff.tsx` next to `diff.ts`).

* **Timeline through time, all branches, reconciliation, forms, agent setup** — every local and origin branch, branches without a chat, dirty
  work signal, agent merge/pull with `auto_finish`; `components/form`; Settings → Agents with logos and Compare nodes; Antigravity; sandboxes
  limited to their own chats' branches, projects and logins. Fixed: instructions never reached agents on computers; Codex API keys and Gemini MCP
  servers were ignored; local-model chats could silently use a cloud model. Verified live with a scripted agent in Chromium: conflict → agent →
  automatic merge, one-server import, and in an Incus container the push/read limits and branches made there. **Not tested:** chats with real
  accounts, real GitHub remotes, Firecracker, Proxmox, macOS, the desktop window with the new UI. `docs/Turnout_MCP.md` is a plan.

* **Runner / provider roles, code browser, repo setup** — Nodes page and Settings split by role; provider-only and runner-only nodes; Code page;
  `docs/Environments.md`. Fixed: a second branch in one sandbox worked on the first one's branch; agents and terminals inherited Turnout's own
  secrets; `setup_cmd` never ran; plain and amended commits did not sync; Retry sent no prompt; a failed destroy left a sandbox stuck; chats
  pinned to a node that stopped running chats waited forever. Verified live with a scripted ACP agent: provider-only node → Incus container →
  two branches, uncommitted work moving from the computer into it, the Code page in Chromium. **Not tested:** a logged-in Claude chat in a
  sandbox, Firecracker, Proxmox, macOS.

* **Standalone desktop, working previews** — the desktop app no longer needs Vite (start page → Hub-served UI, least-privilege capability for
  that origin); `make app`. Previews never worked out of the box (no port in the URL, unresolvable `turnout.local`): now `*.localhost`,
  IPv6-only dev servers, WebSocket pass-through and an explanatory page. The terminal uses the user's login shell, not `$SHELL` (wrong inside
  `nix develop`). Verified in the real app under Xvfb with a Vite project: start before the Hub, sign in, preview, live reload, terminal.

* **Merging, agent setup, sandboxes, frameless desktop** — branch merge/push/compare with agent conflict resolution, Settings → Agents,
  Incus containers + VMs that come online by themselves, New chat page, portal pickers, single top bar, no native window frame.
  Fixed: Incus detection hung on the user socket (sandboxes were invisible); projects could not be deleted after a chat; pushes to a
  local-folder origin were refused; git remotes went stale after a daemon restart; chats stayed `running` after one. Verified live on an
  isolated Hub + node (merge, conflict → agent → approve, config import, container + VM chats up to the agent login, window drag / maximize /
  resize / close under Xvfb). **Not tested:** Firecracker, Proxmox, the macOS window, the Linux folder portal. Hub, daemon and desktop must be
  upgraded together (new RPC variants).

* **Settings, local import, Nodes copy (Stages 1–3)** — Hub: `0004_hub_settings.sql`, `GET/PATCH /settings`
  (`hub::settings` overlay used by preview proxy, GitHub poll, project creation), `DELETE /harness-profiles/{id}`, TS
  export of profile upsert types, local-path `origin_url` import. Daemon: `settings.json` + `TURNOUT_WORKTREE_ROOT` +
  IPC `get_settings`/`update_settings`/`inspect_local_dir`; desktop Tauri commands + native folder picker. UI: Machines →
  Nodes everywhere (incl. BlockView node pill/tooltips, preview, empty states), Nerd Font xterm, `Chat · Plan · Task`
  pill, Local folder import, two-tab `#/settings`. Tests: `SettingsView.test.tsx` (browser notice, Tauri load/edit/save
  + restart banner, profile add/delete, Hub settings PATCH), mode-pill kinds, local-folder import — vitest 75/75, Rust
  190 passed; `make db`, typecheck, `pnpm build`, fmt/clippy/tsc, `cargo check -p turnout-desktop` green. Note:
  `make check-bindings` diffs against git, so it fails until `bindings.ts` (additive +51 lines, regen stable) is committed.

* **Horizontal timeline + project-locked sidebar** — project page is now a horizontal scrollable branch timeline
  (`graphLayout.ts::layoutGraph`: `lanes/nodes/edges/forks/merges/ticks/composer/nowX/width/height`; deprecated
  vertical aliases `HEADER_H`/`SECTION_GAP`/`ROW_H` removed). Sidebar locks to the active project with settled-chat
  drawer (`store/settled.ts`); Settle/Reopen in BlockView, Settle/Unsettle on timeline nodes. Sidebar `+ New chat`
  from a chat page now opens the composer via `takePendingNewChat` on `ProjectView` mount. Tests: layout (timeline,
  merge-back, settled compaction/hiding, composer + ghost fork, empty project), `Sidebar.test.tsx`, Settle/Reopen,
  timeline Settle/Unsettle, pending new-chat handoff — vitest 68/68; `make lint` + `pnpm build` green.

* **Live E2E pass (real `turnout-hub` + `turnoutd` + `claude-agent-acp`)** — flows: empty project chat on `main`,
  follow-up + WS stream, fork `feat/smoke` + CAS snapshot to vault, PTY over WS, project with a local `origin_url`;
  plus empty-origin, legacy-unborn-mirror, daemon-restart and Hub-restart probes (21/21). Bugs fixed:
  1. *Unborn HEAD* (`git rev-parse HEAD … ambiguous argument 'HEAD'`): new projects without origin (or with an empty
     origin) had a bare mirror with no commits. `RepoStore::ensure_initial_commit` now seeds an unsigned empty
     "Initial commit" (author/committer `Turnout <turnout@localhost>`) on `default_branch` + points `HEAD` at it;
     called from `POST /projects`, `github::refresh_origin` (re-init) and `scheduler::engine::build_spec` (heals
     legacy unborn mirrors before every StartBlock). Daemon/CAS tolerate a truly unborn HEAD anyway:
     `runner/git.rs::head_commit` → `""`, `resolve_start` → `Option` (worktree `--orphan -b` / clone
     `symbolic-ref`), `cas::walker::dirty_tree` → `base_commit: ""`, `push_branch` skips, `hydrate` skips checkout.
  2. *Default branch never got a worktree* (`'main' is already used by worktree`): the anchor clone
     (`<code_root>/<repo>`) now always has a **detached HEAD** (`release_anchor_branch`; unborn anchors park on
     `refs/heads/turnout-anchor-unborn`), so every branch incl. the default gets `<repo>-turnout/<slug>`. Existing
     local branches are fast-forwarded to `turnout/<branch>` before `worktree add`.
  3. *Duplicate user prompts*: the daemon re-emitted `UserPrompt` per turn; the Hub is now the only writer.
  4. *Chats stuck in `running`*: every ACP turn that ends with nothing queued emits `completed` (all kinds). The
     ACP session stays alive idle; a follow-up re-grants the sticky lease and the daemon's `start_block` **reuses
     the live session** (sends the prompt, keeps context) instead of respawning. New session only if the daemon
     restarted or a handoff is pending.
  5. *PTY after daemon restart* (`unknown block`): `start_block` caches the block (`local_cache::cache_block`,
     `cached_blocks` table); the PTY stream falls back to the cached `(project, branch)` → local workspace.
  6. *Diff stats ignored new files* (`+0`, empty stat): untracked files now count their lines and get
     ` <path> (new) | N +` stat lines.
  Agent CLIs on the dev Mac: `claude-agent-acp` 0.114 (used for `claude_code`), `claude` 2.1;
  no codex/gemini. Note: there is no `/blocks/{id}/terminal` route — the PTY WebSocket is `/blocks/{id}/pty`.

* **Fix: `git clone … destination path already exists`** — relative `TURNOUT_CODE_ROOT=.dev/code` was passed to
  `git -C .dev/code clone <url> .dev/code/<repo>`, which cloned into `.dev/code/.dev/code/<repo>`; the next start saw no
  checkout at the real path and re-cloned into the stale nested one. Fixed: daemon paths are absolutized
  (`config::absolutize`, also in `WorkspaceManager::new`), and `runner/workspace.rs::heal_checkout` reuses a valid
  checkout root of the same project (refreshing the `turnout` remote URL) and deletes anything else at the target
  (non-git/partial dir, dir merely nested in another repo, checkout whose remote is `/git/<other project>`).

* **UI redesign (Obsidian & Precision Slate)** — design system (`index.css` tokens, `components/ui.tsx`), shell +
  login, SVG git-style branch graph with inline branch chat creation / new-branch fork, Session workspace
  (composer, terminal, preview), Projects (Sync with origin), Machines (Drain, Provision VM, Destroy VM), PWA assets.
  Copy renamed Block → Chat/Session, Node → Machine. Stage 3 QA: copy + colour audit clean, vitest updated for new
  copy/layout + new tests (inline chat + fork, lane chat, Drain, Sync with origin, empty Machines state, composer
  layout row): 59/59 passing; `make lint` + `pnpm build` green.

* **Fix: desktop/daemon never became a node** — root cause: Hub rejects unknown nodes without a join token
  (`join token required`) and dev `.env` has none, so `make dev-daemon` / desktop retried forever while the tray
  said "running". Also: desktop didn't load `.env` (plain `cargo run -p turnout-desktop` fell back to `~/.turnout`
  with no Hub endpoint), and a configured `TURNOUT_JOIN_TOKEN` was re-sent on every reconnect (rejected once used).
  Fixed: auto-enroll (`enroll.rs`), token only on first join/re-join, automatic re-join when the Hub forgets the node,
  `/health` endpoint discovery, `hub.addrs` direct-dial hints, desktop dotenvy + Hub status in the tray.
  Verified live: hub + turnoutd → `dev-laptop online` (auto-enroll), restart reconnects without a token, fresh Hub
  re-join, desktop `smart_attach` path under `env -i` (in-process → online, second attach → External).

* **Phase 2 + integration (V1 core)** — all five workstreams implemented and integrated:
  W1 CAS (store/walker/snapshot/hydrate), Incus/Proxmox/Firecracker providers, full CLI;
  W2 Hub DB repos, API, auth (Bearer/`?token=`/cookie), WS events, encrypted harness profiles,
  two-layer scheduler (+ `0003_lease_holds.sql`); W3 iroh transport (control/Git/blob/PTY/VNC/TCP
  streams), bare mirrors, ETag GitHub sync + PR actions, preview reverse proxy + SPA serving;
  W4 daemon runner (worktrees, ACP, CAS sync, git proxy, PTY, tunnels, offline outbox, IPC,
  Smart Attach); W5 React PWA (graph, blocks, terminal, nodes, auth) + Tauri desktop.
  Integration: single root fallback (W3), PR actions wired to `github::*`, new routes
  `DELETE /projects/{id}`, `POST /projects/{id}/sync`, `POST /nodes/{id}/drain` (+
  `NodeStatus::Draining`), `POST /harness-profiles` + `BLOCK_TCP` in the protocol; CLI uses
  protocol route constants only. Gates green: `make db lint test build`, `cargo check -p
  turnout-desktop`, live Hub smoke test (health, login, `?token=` WS upgrade, `turnout status`,
  clean SIGINT/SIGTERM shutdown — added in integration; previously the Hub had none).
  Known limits: draining is cleared when a node
  reconnects after going offline; desktop bundling
  needs tauri-cli (not installed).

* **Phase 1 (foundation)** — workspace, protocol contracts, migrations, stubs, Makefile, web
  scaffold, desktop scaffold. Working: `make lint test build`, Hub boots (binds iroh, writes
  `hub.key`/`hub.endpoint`, migrates DB, serves `/api/v1/health`), `turnout status`.
  Stubs return `NotImplemented`/`TODO(Wn)` errors. Known: stub `transport::serve` drops the
  iroh endpoint (logs "Endpoint dropped") until W3 implements it.
