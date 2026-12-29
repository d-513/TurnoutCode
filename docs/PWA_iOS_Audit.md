# Turnout Hub PWA & iOS Safari / Mobile Audit

A code-level audit of Turnout Code as a Progressive Web App (PWA) across iOS Safari, iPadOS (Split View & Slide Over), iOS Standalone Home Screen mode, and mobile Chromium.

## Executive Summary

Turnout's mobile architecture (`inset-view` driven by `visualViewport`, bottom sheets via `Popover`, 44px touch targets, bundled fonts, offline IndexedDB snapshots, and hash routing) is already thoughtfully designed around iOS quirks. This audit surfaced **12 concrete defects** across viewport/keyboard handling, WebSocket sleep recovery, safe-area insets, audio capture, service-worker caching, and touch backdrop dismissal — **11 fixed directly in code** and **1 iOS platform constraint (cross-origin OIDC in standalone mode)** documented with workarounds and manual device test steps.

| Severity | Count | Fixed in Code | Platform / Manual Verification |
|---|---:|---:|---:|
| High | 5 | 4 | 1 (iOS standalone OIDC cookie-jar split) |
| Medium | 6 | 6 | — |
| Low / Informational | 4 | 2 | 2 (iOS hardware/WebKit limits) |

---

## Detailed Findings by Category

### 1. Dynamic Viewport, iPadOS Split View / Slide Over & Orientation Rotation

**What already worked well**
- `apps/web/src/lib/viewport.ts` tracks `window.visualViewport` into `--app-h` and `--app-top` on `<html>`, ignored while pinch-zoomed (`vv.scale > 1.01`), and sets `data-keyboard` / `data-cramped`.
- `apps/web/src/index.css` defines `@utility inset-view` (`position: fixed; inset-inline: 0; top: var(--app-top, 0px); height: var(--app-h, 100dvh);`) and switches shell layout via `@custom-variant desk` (keeping landscape phones in the phone shell with `short:`).

**Broken & Fixed**
1. **[High] `tallest` reset broke `data-keyboard` on iOS orientation rotation & iPadOS Split View resize (`apps/web/src/lib/viewport.ts`)**
   - *Cause:* Whenever `window.innerWidth` changed (rotating an iPhone/iPad or dragging the iPadOS Split View divider while the keyboard was open), `tallest` reset to the *keyboard-shrunk* `visualViewport.height`. `keyboardState()` then evaluated `visibleHeight < tallest - 120` as `false`, removing `data-keyboard` and popping `BottomNav` back on top of the keyboard.
   - *Fix:* Seed `tallest.height` from `Math.max(height, Math.round(win.innerHeight || height))`. On iOS Safari (where `interactive-widget=resizes-content` is ignored), `innerHeight` preserves the full layout viewport height even while the keyboard is open, keeping `data-keyboard` accurate across rotations and Split View resizes (while preserving Android Chrome behavior).
2. **[Medium] Stale `visualViewport` after `orientationchange` & bfcache / PWA resume (`apps/web/src/lib/viewport.ts`)**
   - *Cause:* iOS Safari can report intermediate `visualViewport` dimensions during orientation animation or when waking from suspended standalone state.
   - *Fix:* Added `orientationchange` and `pageshow` listeners with follow-up settle checks (`100ms`, `300ms`).

---

### 2. Soft Keyboard Open/Close, `scrollIntoView` & Fixed Header Detachment

**What already worked well**
- `index.html` includes `interactive-widget=resizes-content` for mobile Chromium; `viewport.ts` handles iOS where `interactive-widget` is unsupported.
- `BottomNav` hides under `in-data-[keyboard]:hidden`; top bars hide under `in-data-[cramped]:hidden` on landscape phones.
- `useFollow.ts` only writes `scrollTop` (never `scrollIntoView`), preventing ancestor/document scrolls during streaming.
- `PromptArea` switches Return to newline (`enterKeyHint="enter"`) on `(hover: none) and (pointer: coarse)`.

**Broken & Fixed**
3. **[High] iOS layout viewport `scrollY` left drifted after keyboard dismiss (`apps/web/src/lib/viewport.ts`)**
   - *Cause:* Focusing an input near the bottom of an iOS screen scrolls `window.scrollY > 0`. On `focusout`, `viewport.ts` only ran `setTimeout(apply, 0)` (before iOS's ~250ms keyboard dismiss animation finished) and never reset `window.scrollTo(0, 0)`, leaving fixed headers detached or showing a bottom gap.
   - *Fix:* Added a post-dismiss settle pass (`260ms`) that snaps `window.scrollTo(0, 0)` when focus has left text inputs and the page is not pinch-zoomed (`vv.scale <= 1.01`).
4. **[Medium] Unclamped `focus()` and `scrollIntoView` pushing root document (`apps/web/src/features/auth/Login.tsx`, `apps/web/src/features/graph/ChatComposer.tsx`)**
   - *Cause:* `Login.tsx` called `focus()` without `{ preventScroll: true }`, and `ChatComposer.tsx` called `focus()` plus `scrollIntoView({ block: "nearest", behavior: "smooth" })` on mount, which scrolls ancestors including the root iOS layout viewport.
   - *Fix:* Both now use `focus({ preventScroll: true })`, and `ChatComposer` skips `scrollIntoView` on coarse-pointer touch screens (and honors `prefers-reduced-motion`).
5. **[Medium] `100vh` / keyboard-unaware heights inside modals (`apps/web/src/features/dashboards/LogDialog.tsx`, `apps/web/src/features/artifacts/ArtifactPicker.tsx`)**
   - *Cause:* `LogDialog` used `max-h-[60vh]` (ignoring iOS dynamic toolbars and soft keyboard) and `ArtifactPicker` used `h-[min(60dvh,30rem)]` (which does not shrink when the iOS keyboard opens for its search input).
   - *Fix:* Updated both to derive height from `--app-h` (`max-h-[min(60dvh,calc(var(--app-h,100dvh)*0.6))]` and `h-[min(calc(var(--app-h,100dvh)*0.55),30rem)]`).

---

### 3. Safe Areas (`viewport-fit=cover`, Notch, Dynamic Island & Home Indicator)

**What already worked well**
- `index.html` sets `viewport-fit=cover`.
- `Layout.tsx` applies `pt-safe` on `<header>`, `pb-safe` on `<BottomNav>`, `px-safe` on the shell, and `pt-safe pb-safe pl-[env(safe-area-inset-left)]` on the mobile drawer.
- `Toasts.tsx` offsets by `var(--app-top) + var(--header-h) + env(safe-area-inset-top)`.

**Broken & Fixed**
6. **[High] Full-screen overlays missing top/bottom safe-area insets on iPhone (`Login.tsx`, `SidePane.tsx`, `ChatComposer.tsx`, `QuickOpen.tsx`, `Popover.tsx`)**
   - *Login (`apps/web/src/features/auth/Login.tsx`):* Used `min-h-dvh` without `inset-view` or `pt-safe`/`pb-safe`/`px-safe`; on landscape iPhone or with keyboard up, the form could clip behind the Dynamic Island or get trapped behind the keyboard inside the `height: 100%` body. **Fixed:** Wrapped in `inset-view px-safe pt-safe pb-safe overflow-y-auto overscroll-contain`.
   - *SidePane (`apps/web/src/features/blocks/SidePane.tsx`) & Artifact aside (`apps/web/src/features/graph/ChatComposer.tsx`):* Had `px-safe` only — missing `pt-safe` and `pb-safe`, putting `PaneBar` (including the Close button) directly behind the iOS Dynamic Island / status bar. **Fixed:** Added `max-lg:pt-safe max-lg:pb-safe` and `max-md:pt-safe max-md:pb-safe`.
   - *QuickOpen (`apps/web/src/features/code/QuickOpen.tsx`):* Used `pt-safe top-3 p-2` (putting the card at `top: 12px`, right under the Dynamic Island, while `p-2` competed with `pt-safe`). **Fixed:** Positioned at `top-[calc(0.75rem+env(safe-area-inset-top))]` with safe-area-bounded `max-h` and `w`.
   - *Full-screen Popover / Palette (`apps/web/src/components/Popover.tsx`):* Applied `pt-[calc(0.5rem+env(safe-area-inset-top))]` inside the scrolling sheet, so `Palette`'s `sticky top-0` search bar slid behind the Dynamic Island when scrolling results. **Fixed:** Moved `pt-safe bg-overlay` onto the non-scrolling outer sheet wrapper in `fill` mode so the sticky search bar stays cleanly below the safe area.

---

### 4. Standalone PWA Chrome, Icons, Manifest & Service Worker

**What already worked well**
- `apps/web/public/manifest.webmanifest` defines `display: "standalone"`, `id: "/"`, `scope: "/"`, `start_url: "/#/projects"`, `launch_handler`, `shortcuts`, and full `192`/`512` PNG + maskable + SVG icon sets.
- `apps/web/public/apple-touch-icon.png` is `180×180` opaque RGB PNG (no transparency black-box artifact on iOS Home Screen). `icon-maskable-{192,512}.png` are opaque RGB PNGs.
- `apple-mobile-web-app-status-bar-style="default"` paired with `<meta name="theme-color" media="(prefers-color-scheme: ...)">` is the **correct** choice for dual light/dark apps on iOS 15+ (`black-translucent` forces white status-bar text in light mode, making the clock invisible on light paper).
- `crates/hub/src/proxy.rs` serves `index.html` and `sw.js` with `Cache-Control: no-cache`, hashed `/assets/*` with `public, max-age=31536000, immutable`, and `manifest.webmanifest` with `application/manifest+json`.
- `public/sw.js` explicitly preserves `transformers-cache` (local Whisper models) and never caches `/api/` or `/artifacts/view/`.

**Broken & Fixed**
7. **[Low] `theme-color` and pre-CSS backdrop hex mismatch (`index.html`, `manifest.webmanifest`, `lib/tauri.ts`)**
   - *Cause:* Used legacy cool-green `#fafbfa` / `#121513` instead of Turnout's warm paper/charcoal `--color-bg` (`#fdfcfa` / `#11100e`, matching `lib/terminal.ts`).
   - *Fix:* Aligned all three to `#fdfcfa` (light) and `#11100e` (dark) so the iOS status bar, Safari toolbar, and cold-launch splash seamlessly match the canvas.
8. **[Medium] Service worker could cache a reverse-proxy auth/error HTML page over `/index.html` (`apps/web/public/sw.js`)**
   - *Cause:* Any `200 OK` basic navigation response overwrote `/index.html` in Cache Storage even if it contained no Turnout `/assets/*` tags (e.g., an upstream reverse-proxy login or maintenance page).
   - *Fix:* Guarded `/index.html` cache writes on `assetsOf(html).length > 0`, added `/favicon.svg` and `/apple-touch-icon.png` to `SHELL` precache, and bumped `CACHE` to `turnout-shell-v4`.

**Noted iOS platform limit (no code change required)**
- iOS does not synthesize dark/light splash screens from `manifest.webmanifest`; without device-specific `<link rel="apple-touch-startup-image">` PNGs (~20+ resolutions), iOS shows a brief solid background using `background_color`/initial `html` style before first paint (now matched to `#fdfcfa` / `#11100e`).

---

### 5. Navigation, Swipe-Back Edge Gesture & Process-Kill Restoration

**What already worked well**
- Hash routing (`#/projects`, `#/blocks/:id`, …) works identically under Hub static serving, offline Service Worker fallback, and Tauri without server URL rewrites.
- Mobile navigation uses a bottom `Tree` tab rather than a left-edge swipe drawer, avoiding gesture conflict with iOS's native left-edge swipe-back.

**Broken & Fixed**
9. **[Medium] Phantom Back button & unguarded `sessionStorage` on iOS PWA restart (`apps/web/src/lib/history.ts`)**
   - *Cause:* (a) `startHistory()` called `sessionStorage.getItem(KEY)` without `try/catch` (can throw `SecurityError` in restricted storage modes). (b) If iOS kills a suspended PWA process and relaunches with `history.length === 1` while retaining a stale `history.state.turnout > 0`, the phone top bar displayed a dead Back button.
   - *Fix:* Wrapped `sessionStorage.getItem` in `try/catch` and reset `at = 0; end = 0` whenever `history.length <= 1`.

**Noted iOS platform limit**
- On the Timeline (`BranchGraph.tsx`), edge-to-edge horizontal touch panning (`touch-pan-x`) near the left ~20px screen bezel will still be intercepted by iOS Safari's system swipe-back gesture when there is browser history. Keeping `overscroll-behavior: none` avoids page pull-to-refresh, though iOS Safari still allows rubber-banding when dragging non-overflowing chrome (`<header>`, `<nav>`, or a short conversation that does not exceed container height).

---

### 6. Auth, Cookies, Storage Eviction & WebSocket Sleep Recovery

**What already worked well**
- `crates/hub/src/auth.rs` sets `turnout_session` as `HttpOnly; SameSite=Lax; Max-Age=2592000` (30 days), adds `Secure` behind HTTPS (`X-Forwarded-Proto: https` / `Forwarded: proto=https`), and sets `Domain` for subdomain previews only on non-IP, non-localhost hosts. Server-set `Set-Cookie` cookies are exempt from iOS Safari's 7-day ITP client-side storage cap.
- `api/client.ts` sends both `credentials: "include"` and `Authorization: Bearer` (when token is in `localStorage`), and `wsUrl()` works with cookie-only sessions too (`?token=` falls through to `turnout_session` cookie).

**Broken & Fixed**
10. **[High] Half-open zombie WebSockets and 15–30s reconnect stalls after iOS backgrounding/sleep (`crates/hub/src/ws.rs`, `apps/web/src/api/ws.ts`, `apps/web/src/api/hub.ts`)**
    - *Cause:* iOS suspends WebViews and silently drops TCP sockets in the background. `crates/hub/src/ws.rs` sent no WebSocket Ping keepalives, `api/ws.ts` had no `visibilitychange`/`pageshow`/`online` wake hooks (leaving zombie sockets open or stalling in 15s backoff), and `api/hub.ts` waited up to 30s in offline backoff instead of re-probing on `online` / foreground.
    - *Fix:*
      - Hub (`crates/hub/src/ws.rs`): Added a 30s `Message::Ping` keepalive loop to detect dead mobile/NAT sockets promptly.
      - Web (`apps/web/src/api/ws.ts`): Added `online`, `visibilitychange`, and `pageshow` (`persisted`) listeners that immediately bypass pending backoff and force-reopen potentially half-open sockets after ≥ 30s hidden or bfcache restore (triggering `onReconnect` → `reloadAll()`).
      - Web (`apps/web/src/api/hub.ts`): Immediately calls `retryNow()` on `online` and foreground `visibilitychange` while offline.
11. **[Medium] Unguarded `localStorage` write in `setToken()` (`apps/web/src/api/client.ts`)**
    - *Cause:* `setToken()` called `localStorage.setItem`/`removeItem` without `try/catch` (unlike `getToken()`), which can throw in iOS Private Browsing or quota-exhausted states even when cookie auth succeeded.
    - *Fix:* Wrapped storage writes in `try/catch`.

**Known iOS Standalone PWA Limitation (requires server/product decision or Safari workaround)**
- **[High — iOS Platform Constraint] Cross-origin OIDC login inside iOS Standalone PWA (`apps/web/src/features/auth/Login.tsx`, `crates/hub/src/oidc.rs`):**
  - When a user taps **"Sign in with \<OIDC Provider\>"** (`<a href="/api/v1/auth/oidc/start">`) from an installed iOS Home Screen PWA, navigating to a cross-origin IdP opens an in-app `SFSafariViewController` with **Safari's separate cookie jar**, not the standalone PWA's cookie jar. Because `oidc.rs` binds `state` to the `turnout_oidc_state` `HttpOnly` cookie and sets `turnout_session` on callback, the standalone PWA can either fail with `"missing OIDC state cookie"` or leave the session cookie in Safari instead of the PWA.
  - *Workarounds today:* Use **Password** or **API token** sign-in in the iOS standalone PWA (both are same-origin `fetch()` calls and work seamlessly).
  - *Future full fix (if OIDC in iOS standalone PWA is required):* Support a short-lived one-time auth-code exchange (or PKCE SPA flow) that redirects back to a universal link / custom route or exchanges a one-time code for a token returned to the PWA, or detect `navigator.standalone` and guide the user cleanly.

---

### 7. Input Auto-Zoom, Touch Events, Overscroll, WebGL & Audio/Mic

**What already worked well**
- `apps/web/src/index.css` forces `font-size: 16px` unlayered on `:is(input, textarea):not(.xterm *), .field-box` under `@media (pointer: coarse), (width < 40rem)`, AND `viewport.ts` appends `maximum-scale=1` on iOS (iOS 10+ still allows accessibility pinch-zoom while preventing focus auto-zoom in CodeMirror / xterm).
- `* { touch-action: manipulation; }` eliminates the 300ms double-tap delay while preserving pinch-zoom.
- `features/terminal/open.ts` listens to `@xterm/addon-webgl` `onContextLoss()` and gracefully falls back to the DOM renderer (critical under iOS Safari's 8–16 WebGL context cap and ~256–384 MB canvas memory ceiling).

**Broken & Fixed**
12. **[High] iOS Safari microphone capture silent due to expired user gesture (`apps/web/src/features/voice/capture.ts`)**
    - *Cause:* `startCapture()` constructed `new AudioContext()` *after* `await navigator.mediaDevices.getUserMedia(...)`. On iOS Safari, awaiting the microphone permission prompt expires the user-gesture activation, leaving the newly constructed `AudioContext` stuck `"suspended"` and recording silence.
    - *Fix:* Construct `AudioContext` (with `webkitAudioContext` fallback) and initiate `ctx.resume()` synchronously *before* `await getUserMedia(...)`, closing `ctx` cleanly if `getUserMedia` rejects.
13. **[Medium] `Modal` and `QuickOpen` backdrop dismiss relied solely on `onMouseDown` (`apps/web/src/components/ui.tsx`, `apps/web/src/features/code/QuickOpen.tsx`)**
    - *Cause:* On iOS Safari, tapping a non-interactive `<div>` scrim may not reliably dispatch `mousedown` (which `Popover.tsx` already worked around with `onClick`).
    - *Fix:* Added target-checked `onClick` alongside `onMouseDown` on both scrims (preserving drag-out-of-modal safety on desktop while fixing tap-to-close on iOS).
14. **[Low] Missing `overscroll-contain` on conversation & virtual list scrollers (`apps/web/src/features/blocks/EventStream.tsx`, `apps/web/src/features/code/parts.tsx`)**
    - *Fix:* Added `overscroll-contain` to `EventStream` and `VirtualRows` so scroll chaining never leaks into `<main>` or the document viewport.

**Noted iOS platform limits**
- **HTTPS required for Mic & Service Worker:** On LAN HTTP (`http://192.168.x.x:7878`), iOS Safari disables `navigator.serviceWorker` and `navigator.mediaDevices.getUserMedia` (requires HTTPS via reverse proxy / Tailscale HTTPS).
- **Web Speech API in iOS Standalone PWA:** `webkitSpeechRecognition` (`browserSpeech.ts`) has intermittent `service-not-allowed` failures inside iOS Home Screen PWAs; Hub cloud transcription or local Whisper (`capture.ts`, now fixed) is recommended on iOS.
- **iPad CodeMirror edit font size:** `code.css` bumps `--code-size: 16px` only below `48rem`; on iPads (`>= 48rem`), `viewport.ts`'s `maximum-scale=1` prevents focus auto-zoom while preserving compact 13px code density.

---

## Manual Device Testing Checklist (iOS / iPadOS Hardware)

The following behaviors depend on real WebKit / iOS UIKit runtime behavior and should be verified on a physical iPhone (Dynamic Island + home indicator) and iPad:

1. **Install to Home Screen (HTTPS):** Verify icon rendering (no black border), splash backdrop (`#fdfcfa` light / `#11100e` dark), and status bar legibility in both Light and Dark mode.
2. **Soft keyboard open/close & rotation:** Open a chat on iPhone, tap the composer, rotate portrait → landscape → portrait while the keyboard is up, then dismiss the keyboard. Confirm `BottomNav` stays hidden while typing, reappears on dismiss, and the top header never drifts off-screen.
3. **iPadOS Split View & Slide Over:** Resize Turnout between 1/3, 1/2, and 2/3 screen with the software keyboard open; confirm layout and `data-keyboard` stay accurate.
4. **Full-screen overlays with Dynamic Island:** Open Command Palette (`Search`), Code `QuickOpen`, a chat Side Pane (`Screen`/`Browser`/Artifact), and `Login` in portrait and landscape; confirm no headers/Close buttons collide with the Dynamic Island or home indicator, and tapping the scrim closes `Modal`/`QuickOpen`.
5. **Background / Sleep WebSocket resume:** Leave an active chat running, lock the iPhone for >60 seconds, unlock and resume the PWA; confirm the WebSocket reconnects immediately and missed messages appear automatically.
6. **Voice dictation in standalone PWA (HTTPS):** Tap the mic button, accept the iOS microphone prompt on first use, speak, and confirm audio levels animate and transcript returns (validating the synchronous `AudioContext` unlock).
7. **OIDC in standalone PWA (if configured):** Verify whether your IdP works via same-site SSO or if users should sign in with password / API token in standalone mode.
